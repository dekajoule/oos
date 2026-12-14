// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! HiSLIP (IVI-6.1) on TCP 4880, on a computer always, on the scope with its switch (`remote.hislip`, off by default,
//! ADR 0102); the scope keeps VXI-11, where port 111 is free.
//!
//! A connection is accepted (from the addresses of `net.allow`, `netacl`) and the data payload is handed to the same
//! SCPI interpreter as the raw socket.
//! The session itself is not part of this: no lock is kept, overlap mode is not run, and remote/local is only
//! acknowledged. What is here is the header, the initial exchange that lets a client send that payload, and the
//! reply that carries the SCPI response back.

use oos_system::replies::{Budget, Reservation};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Arc;

pub const PORT: u16 = 4880;
const HEADER: usize = 16;
/// Same ceiling as one SCPI line (`:SOURce:ARB:DATA`).
const MAX_PAYLOAD: usize = 4 << 20;
/// Smallest reply payload of one message, whatever AsyncMaximumMessageSize asks: a smaller one only multiplies the
/// messages (one byte each made a message per byte of the reply).
const MIN_PAYLOAD: usize = 4 << 10;
/// Protocol 1.0. 2.0 (secure connection) is not spoken, so the negotiated version stays 1.0.
const VERSION: u16 = 0x0100;

const INITIALIZE: u8 = 0;
const INITIALIZE_RESPONSE: u8 = 1;
const FATAL_ERROR: u8 = 2;
const ERROR: u8 = 3;
const ASYNC_LOCK: u8 = 4;
const ASYNC_LOCK_RESPONSE: u8 = 5;
const DATA: u8 = 6;
const DATA_END: u8 = 7;
const DEVICE_CLEAR_COMPLETE: u8 = 8;
const DEVICE_CLEAR_ACKNOWLEDGE: u8 = 9;
const ASYNC_REMOTE_LOCAL_CONTROL: u8 = 10;
const ASYNC_REMOTE_LOCAL_RESPONSE: u8 = 11;
const ASYNC_MAXIMUM_MESSAGE_SIZE: u8 = 15;
const ASYNC_MAXIMUM_MESSAGE_SIZE_RESPONSE: u8 = 16;
const ASYNC_INITIALIZE: u8 = 17;
const ASYNC_INITIALIZE_RESPONSE: u8 = 18;
const ASYNC_DEVICE_CLEAR: u8 = 19;
const ASYNC_STATUS_QUERY: u8 = 21;
const ASYNC_STATUS_RESPONSE: u8 = 22;
const ASYNC_DEVICE_CLEAR_ACKNOWLEDGE: u8 = 23;
const ASYNC_LOCK_INFO: u8 = 24;
const ASYNC_LOCK_INFO_RESPONSE: u8 = 25;

const FATAL_BAD_HEADER: u8 = 1;
const FATAL_BAD_INIT: u8 = 3;
/// "Server refused connection due to maximum number of clients exceeded" (IVI-6.1): to a connection over the limits.
const FATAL_MAX_CLIENTS: u8 = 4;
const ERR_TYPE: u8 = 1;
const ERR_LARGE: u8 = 4;

/// One HiSLIP message. `param` is the 32-bit message parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub typ: u8,
    pub control: u8,
    pub param: u32,
    pub data: Vec<u8>,
}

pub fn encode(typ: u8, control: u8, param: u32, data: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(HEADER + data.len());
    o.extend_from_slice(b"HS");
    o.push(typ);
    o.push(control);
    o.extend_from_slice(&param.to_be_bytes());
    o.extend_from_slice(&(data.len() as u64).to_be_bytes());
    o.extend_from_slice(data);
    o
}

/// A header that cannot be a HiSLIP message: the connection is to be closed with a fatal error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadHeader;

/// The big-endian number in `b` (at most 8 bytes: the fields of a HiSLIP header).
fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, &x| n << 8 | u64::from(x))
}

/// Takes one message from `buf`. `Err` is a header that cannot be a message (the connection should close).
pub fn take_message(buf: &mut Vec<u8>) -> Result<Option<Message>, BadHeader> {
    if buf.len() < HEADER {
        return Ok(None);
    }
    if &buf[..2] != b"HS" {
        return Err(BadHeader);
    }
    let n = be(&buf[8..16]) as usize;
    if n > MAX_PAYLOAD {
        return Err(BadHeader);
    }
    if buf.len() < HEADER + n {
        return Ok(None);
    }
    let msg =
        Message { typ: buf[2], control: buf[3], param: be(&buf[4..8]) as u32, data: buf[HEADER..HEADER + n].to_vec() };
    buf.drain(..HEADER + n);
    Ok(Some(msg))
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    New,
    Sync,
    Async,
}

struct Peer<P> {
    role: Role,
    session: u16,
    pending: Vec<u8>,
    msgid: u32,
    program: Option<P>,
}

struct Live {
    id: u16,
    /// Largest SCPI response payload we will put in one message toward this client.
    max_payload: usize,
}

struct Out {
    msgs: Vec<Vec<u8>>,
    /// The SCPI response, sent after `msgs` as DATA messages and a DATA_END (`Reply::messages`).
    reply: Option<Reply>,
    close: bool,
    /// the room of `reply` in the reply budget, exactly its messages (`Room`)
    room: Option<Reservation>,
}

/// A response and how it is split: each message is made as it is sent, so a long reply is not held twice.
struct Reply {
    msgid: u32,
    payload: Vec<u8>,
    max_payload: usize,
}

impl Reply {
    fn messages(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        let n = self.max_payload.max(MIN_PAYLOAD);
        let count = self.payload.len().div_ceil(n).max(1);
        (0..count).map(move |k| {
            let part = &self.payload[k * n..((k + 1) * n).min(self.payload.len())];
            encode(if k + 1 == count { DATA_END } else { DATA }, 0, self.msgid, part)
        })
    }
}

/// One message back.
fn answer(m: Vec<u8>) -> Out {
    Out { msgs: vec![m], reply: None, close: false, room: None }
}

/// Nothing back.
fn quiet() -> Out {
    Out { msgs: Vec::new(), reply: None, close: false, room: None }
}

fn fatal(code: u8) -> Out {
    Out { msgs: vec![encode(FATAL_ERROR, code, 0, b"")], reply: None, close: true, room: None }
}

fn error(code: u8) -> Out {
    answer(encode(ERROR, code, 0, b""))
}

fn subaddress_ok(data: &[u8]) -> bool {
    let s = data.split(|&b| b == 0).next().unwrap_or(data);
    s.is_empty() || s == b"hislip0"
}

fn alloc_id(live: &[Live], next: &mut u16) -> u16 {
    loop {
        let id = *next;
        *next = next.wrapping_add(1);
        if id != 0 && live.iter().all(|l| l.id != id) {
            return id;
        }
    }
}

/// The framing of an answer to a session whose messages carry `max_payload` (`Reply::messages`): a newline, a header
/// per message.
fn framing(max_payload: usize) -> crate::Framing {
    crate::Framing { end: 1, head: HEADER, piece: max_payload.max(MIN_PAYLOAD) }
}

/// One message of a client. `budget`: the session's account in the reply budget, on which a program's answer holds
/// its room, and how long it waits for it (`Room`; None: without the budget, as in tests of the protocol alone).
fn on_program_message<P: crate::Program>(
    peer: &mut Peer<P>,
    live: &mut Vec<Live>,
    next: &mut u16,
    msg: &Message,
    budget: Option<(&oos_system::replies::Link, std::time::Duration)>,
    exec: &mut dyn FnMut(&mut P) -> Option<Vec<u8>>,
) -> Out {
    match msg.typ {
        INITIALIZE if peer.role == Role::New => {
            let client = (msg.param >> 16) as u16;
            // 1.0 is the oldest version we speak; a newer client is answered at 1.0
            if client < VERSION || !subaddress_ok(&msg.data) {
                return fatal(FATAL_BAD_INIT);
            }
            let id = alloc_id(live, next);
            live.push(Live { id, max_payload: MAX_PAYLOAD });
            peer.role = Role::Sync;
            peer.session = id;
            answer(encode(INITIALIZE_RESPONSE, 0, (VERSION as u32) << 16 | id as u32, b""))
        }
        ASYNC_INITIALIZE if peer.role == Role::New => {
            let id = msg.param as u16;
            if !live.iter().any(|l| l.id == id) {
                return fatal(FATAL_BAD_INIT);
            }
            peer.role = Role::Async;
            peer.session = id;
            answer(encode(ASYNC_INITIALIZE_RESPONSE, 0, 0, b""))
        }
        DATA | DATA_END if peer.role == Role::Sync => {
            if peer.pending.len() + msg.data.len() > MAX_PAYLOAD {
                peer.pending.clear();
                return error(ERR_LARGE);
            }
            peer.pending.extend_from_slice(&msg.data);
            peer.msgid = msg.param;
            if msg.typ == DATA {
                return quiet();
            }
            let payload = std::mem::take(&mut peer.pending);
            let mut program = P::new(&String::from_utf8_lossy(&payload));
            let max = live.iter().find(|l| l.id == peer.session).map(|l| l.max_payload).unwrap_or(MAX_PAYLOAD);
            if let Some((link, patience)) = budget {
                *program.room() = Some(crate::Room::new(link.clone(), framing(max), patience));
            }
            let Some(mut resp) = exec(&mut program) else {
                peer.program = Some(program);
                return quiet();
            };
            if !program.has_reply() {
                return quiet();
            }
            resp.push(b'\n');
            let reply = Reply { msgid: peer.msgid, payload: resp, max_payload: max };
            Out { msgs: Vec::new(), reply: Some(reply), close: false, room: program.take_room() }
        }
        ASYNC_MAXIMUM_MESSAGE_SIZE if peer.role != Role::New => {
            let n = msg.data.get(..8).map_or(0, be);
            // the size covers the header; an empty value keeps the default, a small one gives MIN_PAYLOAD
            let payload = match n.checked_sub(HEADER as u64) {
                Some(p) if p > 0 => (p.min(MAX_PAYLOAD as u64) as usize).max(MIN_PAYLOAD),
                _ => MAX_PAYLOAD,
            };
            if let Some(l) = live.iter_mut().find(|l| l.id == peer.session) {
                l.max_payload = payload;
            }
            let ours = MAX_PAYLOAD as u64 + HEADER as u64;
            answer(encode(ASYNC_MAXIMUM_MESSAGE_SIZE_RESPONSE, 0, 0, &ours.to_be_bytes()))
        }
        ASYNC_LOCK if peer.role != Role::New => {
            // acknowledged so the payload can follow; nothing is stored
            answer(encode(ASYNC_LOCK_RESPONSE, 1, 0, b""))
        }
        ASYNC_LOCK_INFO if peer.role != Role::New => answer(encode(ASYNC_LOCK_INFO_RESPONSE, 0, 0, b"")),
        ASYNC_STATUS_QUERY if peer.role != Role::New => answer(encode(ASYNC_STATUS_RESPONSE, 0, 0, b"")),
        ASYNC_REMOTE_LOCAL_CONTROL if peer.role != Role::New => answer(encode(ASYNC_REMOTE_LOCAL_RESPONSE, 0, 0, b"")),
        DEVICE_CLEAR_COMPLETE if peer.role == Role::Sync => {
            peer.pending.clear();
            peer.program = None;
            answer(encode(DEVICE_CLEAR_ACKNOWLEDGE, 0, 0, b""))
        }
        ASYNC_DEVICE_CLEAR if peer.role == Role::Async => {
            peer.pending.clear();
            peer.program = None;
            answer(encode(ASYNC_DEVICE_CLEAR_ACKNOWLEDGE, 0, 0, b""))
        }
        // a trigger carries no SCPI payload
        12 if peer.role == Role::Sync => quiet(),
        _ if peer.role == Role::New => fatal(FATAL_BAD_INIT),
        _ => error(ERR_TYPE),
    }
}

#[cfg(test)]
fn on_message(
    peer: &mut Peer<crate::Line>,
    live: &mut Vec<Live>,
    next: &mut u16,
    msg: &Message,
    exec: &mut dyn FnMut(&str) -> Vec<u8>,
) -> Out {
    on_program_message(peer, live, next, msg, None, &mut |program| Some(program.immediate(exec)))
}

#[cfg(test)]
impl Server<crate::Line> {
    pub(crate) fn poll(&mut self, exec: &mut dyn FnMut(&str) -> Vec<u8>) {
        self.poll_async(&mut |program| Some(program.immediate(exec)));
    }
}

/// Tests of oos-ui: a sync session that takes DATA_END messages, with the real interpreter.
#[cfg(any(test, feature = "testkit"))]
pub struct SyncSession<P> {
    peer: Peer<P>,
    live: Vec<Live>,
    next: u16,
}

#[cfg(any(test, feature = "testkit"))]
impl<P: crate::Program> Default for SyncSession<P> {
    fn default() -> Self {
        let peer = Peer { role: Role::Sync, session: 1, pending: Vec::new(), msgid: 0, program: None };
        SyncSession { peer, live: vec![Live { id: 1, max_payload: MAX_PAYLOAD }], next: 2 }
    }
}

#[cfg(any(test, feature = "testkit"))]
impl<P: crate::Program> SyncSession<P> {
    /// The messages the server sends for a DATA_END with message id `id` and `text`, in order.
    pub fn data_end(&mut self, id: u32, text: &str, exec: &mut dyn FnMut(&mut P) -> Option<Vec<u8>>) -> Vec<Message> {
        let msg = Message { typ: DATA_END, control: 0, param: id, data: text.as_bytes().to_vec() };
        let out = on_program_message(&mut self.peer, &mut self.live, &mut self.next, &msg, None, exec);
        let sent = out.msgs.into_iter().chain(out.reply.iter().flat_map(Reply::messages));
        sent.map(|mut m| take_message(&mut m).expect("a message").expect("a whole one")).collect()
    }
    /// The program that waits for an operation (`*OPC?`), taken out of the session.
    pub fn take_waiting(&mut self) -> Option<P> {
        self.peer.program.take()
    }
}

/// The type of a DATA_END message, for the tests of oos-ui.
#[cfg(any(test, feature = "testkit"))]
pub const DATA_END_TYPE: u8 = DATA_END;

struct Conn<P> {
    s: TcpStream,
    buf: Vec<u8>,
    peer: Peer<P>,
    /// the messages not yet written (#192): the next message is taken once they are out
    out: oos_system::net::Outbox,
    /// the connection ends once its messages are out (the client closed its side, or a fatal error was sent)
    closing: bool,
    /// the client (`net::client`), for `net::MAX_PER_CLIENT`
    client: IpAddr,
    /// the account of its session in the reply budget: the synchronous channel's, which the asynchronous one takes
    /// when it joins the session; and the room of the answer that waits in `out` (a control message, at most 24 bytes
    /// and one at a time, needs none: a message that clears a session is never kept from running by the budget)
    link: oos_system::replies::Link,
    held: Vec<Reservation>,
}

impl<P> Conn<P> {
    /// Writes what the socket takes now of the replies not yet written; the room of what is out is given back.
    fn flush(&mut self) -> oos_system::net::Sent {
        let sent = self.out.flush(&self.s);
        if self.out.is_empty() {
            self.held.clear();
        }
        sent
    }

    /// `room` beside what waits in `out`.
    fn hold(&mut self, room: Option<Reservation>) {
        self.held.extend(room);
    }
}

/// The listener. `closed` until `set_open`: the scope opens it only with `remote.hislip` (ADR 0102).
pub struct Server<P> {
    l: Option<TcpListener>,
    conns: Vec<Conn<P>>,
    live: Vec<Live>,
    next: u16,
    /// who may connect (`netacl`, net.allow; empty: this network): new connections, and after a change those held
    pub acl: oos_system::netacl::Shared,
    /// the changes of `acl` looked at (`netacl::Shared::changed`)
    acl_seen: u64,
    /// the reply budget of the remote services (`oos_system::replies::shared`; a test gives its own)
    budget: Arc<Budget>,
    /// when a client that does not take its replies is given up (`net::Limits`); a test sets them far out
    send_limits: oos_system::net::Limits,
}

impl<P: crate::Program> Server<P> {
    pub fn open(port: u16) -> Self {
        let mut server = Self::closed();
        server.set_open(Some(port));
        server
    }

    pub fn closed() -> Self {
        let acl = oos_system::netacl::Shared::default();
        Server {
            l: None,
            conns: Vec::new(),
            live: Vec::new(),
            next: 1,
            acl,
            acl_seen: 0,
            budget: oos_system::replies::shared().clone(),
            send_limits: Default::default(),
        }
    }

    /// System > Network > Remote services > HiSLIP: the port open (`Some`), or closed with its connections and their
    /// sessions.
    pub fn set_open(&mut self, port: Option<u16>) {
        match port {
            Some(p) if self.l.is_none() => {
                if !self.listen_again(p) {
                    eprintln!("oos-ui: HiSLIP port {} not available", p);
                }
            }
            Some(_) => {}
            None => {
                if self.l.take().is_some() {
                    eprintln!("oos-ui: HiSLIP off");
                }
                self.conns.clear();
                self.live.clear();
            }
        }
    }

    /// A port that was still taken when it was opened (the oos-ui before this one, ending, #212): taken now if it is
    /// free. True when that happened; nothing is said when it is still taken (it is tried again).
    pub fn listen_again(&mut self, port: u16) -> bool {
        if self.l.is_some() {
            return false;
        }
        self.l = oos_system::net6::tcp_service(port, "HiSLIP");
        self.l.is_some()
    }

    pub fn port(&self) -> Option<u16> {
        self.l.as_ref().and_then(|l| l.local_addr().ok()).map(|a| a.port())
    }

    /// The sockets whose input `poll_async` waits for: the listener and every connection that still reads (one at the
    /// end of its input stays readable and would end every wait of the frame loop).
    pub fn wake_fds(&self, out: &mut Vec<std::os::fd::RawFd>) {
        use std::os::fd::AsRawFd;
        out.extend(self.l.iter().map(|l| l.as_raw_fd()));
        out.extend(self.conns.iter().filter(|c| !c.closing).map(|c| c.s.as_raw_fd()));
    }

    /// Takes the connections waiting at the listener, as far as the limits in all and per client let it (`net::admit`).
    fn accept(&mut self) {
        if let Some(l) = &self.l {
            let (conns, budget, limits) = (&mut self.conns, &self.budget, self.send_limits);
            // one over the limits in all and per client (`net::admit`) is told so with a fatal error and closed; at
            // most `net::MAX_ACCEPTS` are taken a pass, a flood waits in the backlog
            oos_system::net::accept_from(l, &self.acl, |s| {
                let client = oos_system::net::client_of(&s);
                if let Err(why) = oos_system::net::admit(conns.iter().map(|c| c.client), client) {
                    oos_system::net::log_refusal_of("HiSLIP", "FatalError 4", Some(client), why);
                    return refuse(&s);
                }
                conns.push(Conn {
                    s,
                    buf: Vec::new(),
                    peer: Peer { role: Role::New, session: 0, pending: Vec::new(), msgid: 0, program: None },
                    out: oos_system::net::Outbox::with(limits),
                    closing: false,
                    client,
                    link: budget.link(),
                    held: Vec::new(),
                });
            });
            // the count of refusals the log left out, once they have been quiet for a second
            oos_system::net::flush_refusals();
        }
    }

    /// The program of connection `i` that waits (for an operation, or for the room of its answer) is run as far as it
    /// gets now; its answer goes out. True when the connection is gone.
    fn resume(&mut self, i: usize, exec: &mut dyn FnMut(&mut P) -> Option<Vec<u8>>) -> bool {
        let Some(mut program) = self.conns[i].peer.program.take() else { return false };
        let Some(mut response) = exec(&mut program) else {
            self.conns[i].peer.program = Some(program);
            return false;
        };
        if !program.has_reply() {
            return false;
        }
        response.push(b'\n');
        let peer = &self.conns[i].peer;
        // split as its room was counted when the program was taken
        let max = match program.room() {
            Some(room) => room.framing().piece,
            None => self.live.iter().find(|live| live.id == peer.session).map_or(MAX_PAYLOAD, |live| live.max_payload),
        };
        let reply = Reply { msgid: peer.msgid, payload: response, max_payload: max };
        let c = &mut self.conns[i];
        for message in reply.messages() {
            c.out.push(&message);
        }
        c.hold(program.take_room());
        c.flush() == oos_system::net::Sent::Gone
    }

    pub fn poll_async(&mut self, exec: &mut dyn FnMut(&mut P) -> Option<Vec<u8>>) {
        self.accept();
        // net.allow changed on the screen: a connection the list now leaves out is closed with its session
        let recheck = self.acl.changed(&mut self.acl_seen);
        let mut i = 0;
        while i < self.conns.len() {
            let left_out = recheck && !self.acl.permits_peer(self.conns[i].s.peer_addr());
            let c = &mut self.conns[i];
            let end = oos_system::net::flush_and_read(
                &c.s,
                &mut c.out,
                &mut c.buf,
                c.closing,
                left_out,
                MAX_PAYLOAD + HEADER,
            );
            if c.out.is_empty() {
                c.held.clear();
            }
            let (eof, mut closed) = (end.eof, end.closed);
            let clearing =
                self.conns[i].buf.get(2).is_some_and(|typ| matches!(*typ, DEVICE_CLEAR_COMPLETE | ASYNC_DEVICE_CLEAR));
            // the messages of a connection are taken once the replies before them are out, also those a client sent
            // before it closed its side; a program that waits (`*OPC?`) is not resumed after the end of the input
            let mut stop = false;
            // nor one that waits for the room of its answer: it is dropped with the room of its answers so far
            if eof {
                self.conns[i].peer.program = None;
            }
            let ready = !closed && self.conns[i].out.is_empty();
            if ready && !clearing {
                closed = self.resume(i, exec);
            }
            while ready && !closed && !stop && self.conns[i].out.is_empty() {
                if self.conns[i].peer.program.is_some()
                    && !self.conns[i]
                        .buf
                        .get(2)
                        .is_some_and(|typ| matches!(*typ, DEVICE_CLEAR_COMPLETE | ASYNC_DEVICE_CLEAR))
                {
                    break;
                }
                let msg = match take_message(&mut self.conns[i].buf) {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(BadHeader) => {
                        self.conns[i].out.push(&encode(FATAL_ERROR, FATAL_BAD_HEADER, 0, b""));
                        stop = true;
                        break;
                    }
                };
                let clear = matches!(msg.typ, DEVICE_CLEAR_COMPLETE | ASYNC_DEVICE_CLEAR);
                let was = self.conns[i].peer.role;
                let link = self.conns[i].link.clone();
                let c = &mut self.conns[i];
                let budget = Some((&link, self.send_limits.stall));
                let out = on_program_message(&mut c.peer, &mut self.live, &mut self.next, &msg, budget, exec);
                // the asynchronous channel joins its session: both count on the synchronous channel's account
                if was == Role::New && self.conns[i].peer.role == Role::Async {
                    let id = self.conns[i].peer.session;
                    let sync = self.conns.iter().find(|c| c.peer.role == Role::Sync && c.peer.session == id);
                    if let Some(link) = sync.map(|c| c.link.clone()) {
                        self.conns[i].link = link;
                    }
                }
                if clear {
                    let id = self.conns[i].peer.session;
                    for c in &mut self.conns {
                        if c.peer.session == id {
                            c.peer.pending.clear();
                            c.peer.program = None;
                            c.buf.clear();
                        }
                    }
                }
                // the answer holds its own room; the control messages need none
                let c = &mut self.conns[i];
                c.hold(out.room);
                let replies = out.reply.iter().flat_map(Reply::messages);
                for m in out.msgs.into_iter().chain(replies) {
                    c.out.push(&m);
                }
                closed |= self.conns[i].flush() == oos_system::net::Sent::Gone;
                stop |= out.close;
            }
            // a client that closed its side, or one that was told a fatal error, goes once its messages are out
            // after a fatal error nothing more is taken from this connection
            if stop {
                self.conns[i].buf.clear();
            }
            if (eof || stop) && !closed {
                self.conns[i].flush();
                closed = self.conns[i].out.is_empty();
                self.conns[i].closing = true;
            }
            if closed {
                let peer = self.conns.remove(i).peer;
                if peer.role == Role::Sync {
                    self.live.retain(|l| l.id != peer.session);
                    for sibling in (0..self.conns.len()).rev() {
                        let other = &self.conns[sibling].peer;
                        if other.role == Role::Async && other.session == peer.session {
                            self.conns.remove(sibling);
                            // An earlier sibling shifts the next unpolled connection left.
                            i -= usize::from(sibling < i);
                        }
                    }
                }
            } else {
                i += 1;
            }
        }
    }
}

/// A connection over the limits (`net::admit`): what it sent is read away, the fatal error "maximum number of clients
/// exceeded" goes out in one write that does not wait (16 bytes, which an empty send buffer takes), and it is closed.
fn refuse(s: &TcpStream) {
    oos_system::net::drain(s);
    let _ = oos_system::net::write_now(s, &encode(FATAL_ERROR, FATAL_MAX_CLIENTS, 0, b""));
    let _ = s.shutdown(std::net::Shutdown::Write);
}

// the reply budget and the limits of the connections, apart from the tests of the protocol below
#[cfg(test)]
mod budget_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::io::{ErrorKind, Read};
    use std::time::{Duration, Instant};

    /// What the server sends for `out`, in order.
    fn sent(out: &Out) -> Vec<Vec<u8>> {
        out.msgs.iter().cloned().chain(out.reply.iter().flat_map(Reply::messages)).collect()
    }

    /// AsyncMaximumMessageSize of 17 bytes (a payload of one byte) made a message per byte of the reply: a 1 MiB reply
    /// became a list of a million messages. The payload of a message is now at least MIN_PAYLOAD, and the messages
    /// are made as they are sent.
    #[test]
    fn a_tiny_maximum_message_size_still_gives_messages_of_min_payload() {
        let mut peer = Peer { role: Role::New, session: 0, pending: Vec::new(), msgid: 0, program: None };
        let (mut live, mut next) = (Vec::new(), 1u16);
        let mut exec = |_: &str| vec![b'a'; 1 << 20];
        let init = Message { typ: INITIALIZE, control: 0, param: 0x0100_0000, data: b"hislip0".to_vec() };
        on_message(&mut peer, &mut live, &mut next, &init, &mut exec);
        let size = Message { typ: ASYNC_MAXIMUM_MESSAGE_SIZE, control: 0, param: 0, data: 17u64.to_be_bytes().into() };
        on_message(&mut peer, &mut live, &mut next, &size, &mut exec);
        let query = Message { typ: DATA_END, control: 0, param: 5, data: b"X?\n".to_vec() };
        let out = sent(&on_message(&mut peer, &mut live, &mut next, &query, &mut exec));
        assert_eq!(out.len(), ((1 << 20) + 1usize).div_ceil(MIN_PAYLOAD));
        let mut back = Vec::new();
        for (k, m) in out.iter().enumerate() {
            let m = take_message(&mut m.clone()).unwrap().unwrap();
            assert_eq!((m.typ, m.param), (if k + 1 == out.len() { DATA_END } else { DATA }, 5));
            assert!(m.data.len() <= MIN_PAYLOAD);
            back.extend_from_slice(&m.data);
        }
        assert_eq!((back.len(), back[0], back[back.len() - 1]), ((1 << 20) + 1, b'a', b'\n'));
        // a reply of exactly one message's payload is one DATA_END
        let reply = Reply { msgid: 1, payload: vec![0; MIN_PAYLOAD], max_payload: MIN_PAYLOAD };
        assert_eq!(reply.messages().count(), 1);
        let empty = Reply { msgid: 1, payload: Vec::new(), max_payload: MIN_PAYLOAD };
        assert_eq!(take_message(&mut empty.messages().next().unwrap()).unwrap().unwrap().typ, DATA_END);
    }

    fn exec_idn(c: &str) -> Vec<u8> {
        if c == "*IDN?" {
            b"OOS,unit".to_vec()
        } else {
            Vec::new()
        }
    }

    #[test]
    fn the_payload_is_the_scpi_and_the_lock_is_not_kept() {
        let mut peer = Peer { role: Role::New, session: 0, pending: Vec::new(), msgid: 0, program: None };
        let mut live = Vec::new();
        let mut next = 1u16;
        let mut exec = exec_idn;
        let init = on_message(
            &mut peer,
            &mut live,
            &mut next,
            &Message { typ: INITIALIZE, control: 0, param: 0x0100_0000, data: b"hislip0".to_vec() },
            &mut exec,
        );
        assert!(!init.close);
        let resp = take_message(&mut init.msgs[0].clone()).unwrap().unwrap();
        assert_eq!(resp.typ, INITIALIZE_RESPONSE);
        assert_eq!(resp.param >> 16, VERSION as u32);
        let id = resp.param as u16;
        assert_ne!(id, 0);
        // a second client is also told the lock succeeded: no session lock is stored
        let mut other = Peer { role: Role::Sync, session: id, pending: Vec::new(), msgid: 0, program: None };
        let lock = on_message(
            &mut other,
            &mut live,
            &mut next,
            &Message { typ: ASYNC_LOCK, control: 1, param: 0, data: Vec::new() },
            &mut exec,
        );
        let again = on_message(
            &mut peer,
            &mut live,
            &mut next,
            &Message { typ: ASYNC_LOCK, control: 1, param: 0, data: Vec::new() },
            &mut exec,
        );
        assert_eq!(take_message(&mut lock.msgs[0].clone()).unwrap().unwrap().control, 1);
        assert_eq!(take_message(&mut again.msgs[0].clone()).unwrap().unwrap().control, 1);
        // the payload may arrive in pieces; only the SCPI text is interpreted
        on_message(
            &mut peer,
            &mut live,
            &mut next,
            &Message { typ: DATA, control: 0, param: 1, data: b"*ID".to_vec() },
            &mut exec,
        );
        let end = on_message(
            &mut peer,
            &mut live,
            &mut next,
            &Message { typ: DATA_END, control: 1, param: 3, data: b"N?\n".to_vec() },
            &mut exec,
        );
        let data = take_message(&mut sent(&end)[0]).unwrap().unwrap();
        assert_eq!(data.typ, DATA_END);
        assert_eq!(data.param, 3);
        assert_eq!(data.data, b"OOS,unit\n");
    }

    #[test]
    fn a_socket_round_trip_answers_idn() {
        let mut h = Server::<crate::Line>::open(0);
        let port = h.port().expect("port");
        // no deadline: a missing answer hangs the test, a slow or busy computer does not fail it (ADR 0020)
        let t = std::thread::spawn(move || {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            c.write_all(&encode(INITIALIZE, 0, 0x0200_4F53, b"hislip0")).unwrap();
            let mut buf = Vec::new();
            let resp = read_one(&mut c, &mut buf);
            assert_eq!(resp.typ, INITIALIZE_RESPONSE);
            assert_eq!(resp.param >> 16, VERSION as u32, "a newer client is answered at 1.0");
            let id = resp.param as u16;
            let mut a = TcpStream::connect(("127.0.0.1", port)).unwrap();
            a.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            a.write_all(&encode(ASYNC_INITIALIZE, 0, id as u32, b"")).unwrap();
            let mut abuf = Vec::new();
            assert_eq!(read_one(&mut a, &mut abuf).typ, ASYNC_INITIALIZE_RESPONSE);
            c.write_all(&encode(DATA_END, 0, 0xffff_ff00, b"*IDN?\n")).unwrap();
            let data = read_one(&mut c, &mut buf);
            assert_eq!((data.typ, data.data.as_slice()), (DATA_END, &b"OOS,unit\n"[..]));
        });
        while !t.is_finished() {
            h.poll(&mut exec_idn);
            std::thread::sleep(Duration::from_millis(5));
        }
        t.join().unwrap();
    }

    /// A client that sends a query and closes its side at once (#192, Copilot's review of #269) still gets the
    /// answer before the connection goes.
    #[test]
    fn a_query_before_the_end_of_the_input_is_still_answered() {
        let mut h = Server::<crate::Line>::open(0);
        let port = h.port().expect("port");
        let t = std::thread::spawn(move || {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            c.write_all(&encode(INITIALIZE, 0, 0x0100_4F53, b"hislip0")).unwrap();
            let mut buf = Vec::new();
            assert_eq!(read_one(&mut c, &mut buf).typ, INITIALIZE_RESPONSE);
            c.write_all(&encode(DATA_END, 0, 0xffff_ff00, b"*IDN?\n")).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            let data = read_one(&mut c, &mut buf);
            assert_eq!((data.typ, data.data.as_slice()), (DATA_END, &b"OOS,unit\n"[..]));
        });
        while !t.is_finished() {
            h.poll(&mut exec_idn);
            std::thread::sleep(Duration::from_millis(5));
        }
        t.join().unwrap();
    }

    // Break it catches: the switch turned off while a session runs, and the session or the port stays (the scope
    // would answer HiSLIP with `remote.hislip = off`), or a closed server that cannot be opened again
    #[test]
    fn switched_off_it_closes_the_port_and_its_sessions_and_opens_again() {
        let mut h = Server::<crate::Line>::closed();
        assert_eq!(h.port(), None);
        for _ in 0..2 {
            h.set_open(Some(0));
            let port = h.port().expect("port");
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let mut c = connect(&mut h, addr);
            c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            c.write_all(&encode(INITIALIZE, 0, 0x0100_4F53, b"hislip0")).unwrap();
            let mut buf = Vec::new();
            let t = std::thread::spawn(move || (read_one(&mut c, &mut buf).typ, c));
            while !t.is_finished() {
                h.poll(&mut exec_idn);
                std::thread::sleep(Duration::from_millis(5));
            }
            let (typ, mut c) = t.join().unwrap();
            assert_eq!((typ, h.live.len()), (INITIALIZE_RESPONSE, 1));
            h.set_open(None);
            assert_eq!((h.port(), h.conns.len(), h.live.len()), (None, 0, 0));
            match c.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
                other => panic!("the session stayed: {other:?}"),
            }
            assert!(TcpStream::connect(addr).is_err(), "nothing listens on {port}");
        }
    }

    // Break it catches: a port still held at the start (the oos-ui before, #212) leaves HiSLIP closed for good while
    // its switch says on
    #[test]
    fn a_port_taken_at_the_start_is_taken_once_it_is_free() {
        let held = oos_system::net6::tcp(0).unwrap();
        let port = held.local_addr().unwrap().port();
        let mut h = Server::<crate::Line>::closed();
        h.set_open(Some(port));
        assert_eq!(h.port(), None, "the port is held");
        assert!(!h.listen_again(port) && h.port().is_none());
        drop(held);
        assert!(h.listen_again(port));
        assert_eq!(h.port(), Some(port));
        assert!(!h.listen_again(port), "open already: nothing new");
        h.set_open(None);
    }

    fn loopback() -> (Server<crate::Line>, std::net::SocketAddr) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server = Server::closed();
        server.l = Some(listener);
        (server, addr)
    }

    fn connect(server: &mut Server<crate::Line>, addr: std::net::SocketAddr) -> TcpStream {
        let client = TcpStream::connect(addr).unwrap();
        let count = server.conns.len();
        wait_for("server accepts loopback connection", |_| {
            server.poll(&mut exec_idn);
            (server.conns.len() > count).then_some(())
        });
        // Set the limits before the first request, including initialization and the short control replies.
        let limits = oos_system::net::Limits { stall: Duration::MAX, total: Duration::MAX };
        server.conns.last_mut().unwrap().out = oos_system::net::Outbox::with(limits);
        client
    }

    const NO_PROGRESS: Duration = Duration::from_secs(10 * 60);

    fn wait_for<T>(what: &str, step: impl FnMut(&mut bool) -> Option<T>) -> T {
        wait_for_with_clock(what, step, Instant::now)
    }

    fn wait_for_with_clock<T>(
        what: &str,
        mut step: impl FnMut(&mut bool) -> Option<T>,
        mut now: impl FnMut() -> Instant,
    ) -> T {
        let mut last_progress = now();
        loop {
            let mut progressed = false;
            if let Some(result) = step(&mut progressed) {
                return result;
            }
            // Give the step a chance to observe progress after the test was descheduled.
            let now = now();
            if progressed {
                last_progress = now;
            } else {
                assert!(now - last_progress < NO_PROGRESS, "{what}: no progress for {NO_PROGRESS:?}");
            }
            std::thread::yield_now();
        }
    }

    fn receive(
        read: impl FnOnce(&mut [u8]) -> std::io::Result<usize>,
        bytes: &mut Vec<u8>,
        progressed: &mut bool,
    ) -> bool {
        let mut chunk = [0; 8192];
        match read(&mut chunk) {
            Ok(0) => true,
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                *progressed = true;
                false
            }
            Err(e) if oos_system::net::later(&e) => false,
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn partial_reply_refreshes_the_watchdog_until_it_stalls() {
        let start = Instant::now();
        let half = NO_PROGRESS / 2;
        let mut times =
            [start, start + half, start + NO_PROGRESS, start + NO_PROGRESS + half, start + 2 * NO_PROGRESS].into_iter();
        let frame = encode(DATA_END, 0, 7, b"OOS,unit\n");
        let mut arrivals = [Some(&frame[..1]), Some(&frame[1..2]), None, None].into_iter();
        let mut bytes = Vec::new();
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_for_with_clock(
                "partial reply",
                |progressed| {
                    let arrival = arrivals.next().expect("watchdog should have expired");
                    assert!(!receive(
                        |chunk| match arrival {
                            Some(mut part) => part.read(chunk),
                            None => Err(ErrorKind::WouldBlock.into()),
                        },
                        &mut bytes,
                        progressed,
                    ));
                    assert!(take_message(&mut bytes).unwrap().is_none());
                    None::<()>
                },
                || times.next().unwrap(),
            );
        }))
        .unwrap_err();
        assert_eq!(failure.downcast_ref::<String>(), Some(&format!("partial reply: no progress for {NO_PROGRESS:?}")));
        assert_eq!(arrivals.len(), 0, "watchdog expired before the last byte had been idle for the full interval");
        assert_eq!(bytes, frame[..2]);
    }

    fn exchange(
        server: &mut Server<crate::Line>,
        client: &mut TcpStream,
        frame: Vec<u8>,
        reply_type: u8,
        what: &str,
    ) -> Message {
        client.write_all(&frame).unwrap();
        let mut bytes = Vec::new();
        let reply = wait_for(what, |progressed| {
            server.poll(&mut exec_idn);
            assert!(
                !receive(|chunk| oos_system::net::read_now(client, chunk), &mut bytes, progressed),
                "{what}: connection closed before its reply"
            );
            take_message(&mut bytes).unwrap()
        });
        assert_eq!(reply.typ, reply_type);
        reply
    }

    fn initialize(server: &mut Server<crate::Line>, sync: &mut TcpStream) -> u16 {
        let request = encode(INITIALIZE, 0, u32::from(VERSION) << 16, b"hislip0");
        exchange(server, sync, request, INITIALIZE_RESPONSE, "sync initialization reply").param as u16
    }

    fn initialize_async(server: &mut Server<crate::Line>, asynchronous: &mut TcpStream, id: u16) {
        let request = encode(ASYNC_INITIALIZE, 0, u32::from(id), b"");
        exchange(server, asynchronous, request, ASYNC_INITIALIZE_RESPONSE, "async initialization reply");
    }

    #[test]
    fn sync_close_reclaims_its_async_slot_after_the_reply_drains() {
        let (mut h, addr) = loopback();
        // Accept this async socket before the sync socket so removing it also moves the poll cursor.
        let mut asynchronous = connect(&mut h, addr);
        let mut other_sync = connect(&mut h, addr);
        let other_id = initialize(&mut h, &mut other_sync);
        let mut sync = connect(&mut h, addr);
        let id = initialize(&mut h, &mut sync);
        initialize_async(&mut h, &mut asynchronous, id);
        let mut other_async = connect(&mut h, addr);
        initialize_async(&mut h, &mut other_async, other_id);
        assert_eq!(h.conns.len(), 4);

        let mut payload = vec![b'x'; MAX_PAYLOAD];
        payload.resize(2 * MAX_PAYLOAD, b'y');
        let mut calls = 0;
        let mut exec = |command: &str| {
            assert_eq!(command, "*IDN?");
            calls += 1;
            payload.clone()
        };
        sync.write_all(&encode(DATA_END, 0, 7, b"*IDN?\n")).unwrap();
        wait_for("sync reply is queued", |_| {
            h.poll(&mut exec);
            let conn = h
                .conns
                .iter()
                .find(|c| c.peer.role == Role::Sync && c.peer.session == id)
                .expect("sync connection closed before its reply was queued");
            (!conn.out.is_empty()).then_some(())
        });
        sync.shutdown(std::net::Shutdown::Write).unwrap();

        let mut bytes = Vec::new();
        let mut closing = false;
        wait_for("sync reply drains and session is reclaimed", |progressed| {
            h.poll(&mut exec);
            let eof = receive(|chunk| oos_system::net::read_now(&sync, chunk), &mut bytes, progressed);
            if h.live.iter().any(|l| l.id == id) {
                assert!(!eof, "sync connection closed before the session was removed");
                let sync_closing =
                    h.conns.iter().any(|c| c.peer.role == Role::Sync && c.peer.session == id && c.closing);
                *progressed |= sync_closing && !closing;
                closing = sync_closing;
                assert!(h.conns.iter().any(|c| c.peer.role == Role::Async && c.peer.session == id));
                None
            } else {
                Some(())
            }
        });
        assert_eq!(h.conns.len(), 2, "both connection slots must be reclaimed in the poll that removes the session");
        assert!(h.conns.iter().all(|c| c.peer.session == other_id));
        assert_eq!(h.live.len(), 1);
        let mut async_bytes = Vec::new();
        wait_for("paired async EOF", |progressed| {
            receive(|chunk| oos_system::net::read_now(&asynchronous, chunk), &mut async_bytes, progressed).then_some(())
        });
        assert!(async_bytes.is_empty());

        wait_for("sync EOF after the reply", |progressed| {
            receive(|chunk| oos_system::net::read_now(&sync, chunk), &mut bytes, progressed).then_some(())
        });
        for part in payload.chunks(MAX_PAYLOAD) {
            let frame =
                take_message(&mut bytes).expect("valid reply header").expect("sync EOF before a complete DATA frame");
            assert_eq!((frame.typ, frame.param, frame.data.len()), (DATA, 7, part.len()));
            assert!(frame.data == part, "reply payload differs or arrived out of order");
        }
        let end = take_message(&mut bytes).expect("valid reply header").expect("sync EOF before DATA_END");
        assert_eq!((end.typ, end.param, end.data.as_slice()), (DATA_END, 7, &b"\n"[..]));
        assert!(bytes.is_empty());
        assert_eq!(calls, 1);
        exchange(
            &mut h,
            &mut other_async,
            encode(ASYNC_STATUS_QUERY, 0, 0, b""),
            ASYNC_STATUS_RESPONSE,
            "other session async status reply",
        );
    }

    #[test]
    fn async_first_close_leaves_the_sync_session_usable() {
        let (mut h, addr) = loopback();
        let mut sync = connect(&mut h, addr);
        let id = initialize(&mut h, &mut sync);
        let mut asynchronous = connect(&mut h, addr);
        initialize_async(&mut h, &mut asynchronous, id);
        asynchronous.shutdown(std::net::Shutdown::Both).unwrap();
        wait_for("async-first socket is reclaimed", |_| {
            h.poll(&mut exec_idn);
            (h.conns.len() == 1).then_some(())
        });
        assert_eq!(h.live.len(), 1);
        assert_eq!(h.live[0].id, id);
        let data = exchange(&mut h, &mut sync, encode(DATA_END, 0, 7, b"*IDN?\n"), DATA_END, "sync IDN reply");
        assert_eq!((data.param, data.data.as_slice()), (7, &b"OOS,unit\n"[..]));
        sync.shutdown(std::net::Shutdown::Write).unwrap();
        wait_for("sync session is released after async-first close", |_| {
            h.poll(&mut exec_idn);
            h.live.is_empty().then_some(())
        });
        assert!(h.conns.is_empty());
    }

    fn read_one(c: &mut TcpStream, buf: &mut Vec<u8>) -> Message {
        let mut tmp = [0u8; 256];
        loop {
            if let Ok(Some(m)) = take_message(buf) {
                return m;
            }
            match c.read(&mut tmp) {
                Ok(0) => panic!("closed"),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
                Err(e) => panic!("{e}"),
            }
        }
    }

    fn peer(role: Role) -> Peer<crate::Line> {
        Peer { role, session: 1, pending: Vec::new(), msgid: 0, program: None }
    }

    /// Feeds `typ` to a peer in `role` with one open session. Returns the answer and whether the peer is closed.
    fn feed(role: Role, typ: u8, param: u32, data: &[u8]) -> (Out, Peer<crate::Line>) {
        let mut p = peer(role);
        let mut live = vec![Live { id: 1, max_payload: MAX_PAYLOAD }];
        let mut next = 2u16;
        let m = Message { typ, control: 0, param, data: data.to_vec() };
        let out = on_message(&mut p, &mut live, &mut next, &m, &mut |_| Vec::new());
        (out, p)
    }

    /// A message type a peer may not send in its role is answered with an error, or a fatal error before
    /// initialisation, and never reaches the interpreter or changes the role.
    #[test]
    fn hostile_a_message_of_the_wrong_type_is_rejected() {
        for typ in [0xFEu8, ERROR, FATAL_ERROR, INITIALIZE_RESPONSE] {
            let (out, p) = feed(Role::Sync, typ, 0, b"*IDN?");
            assert_eq!(sent(&out), vec![encode(ERROR, ERR_TYPE, 0, b"")], "type {typ}");
            assert!(!out.close && p.pending.is_empty() && p.role == Role::Sync);
            let (out, _) = feed(Role::Async, typ, 0, b"");
            assert_eq!(sent(&out), vec![encode(ERROR, ERR_TYPE, 0, b"")], "async type {typ}");
        }
        // an asynchronous peer sends no program data
        let (out, p) = feed(Role::Async, DATA_END, 1, b"*IDN?\n");
        assert_eq!(sent(&out), vec![encode(ERROR, ERR_TYPE, 0, b"")]);
        assert!(p.pending.is_empty());
    }

    /// Anything but an initialisation before the connection has a role is fatal and closes it.
    #[test]
    fn hostile_a_message_before_initialisation_is_fatal() {
        for typ in [DATA, DATA_END, DEVICE_CLEAR_COMPLETE, ASYNC_LOCK, ASYNC_STATUS_QUERY, 0xFE] {
            let (out, p) = feed(Role::New, typ, 0, b"*IDN?\n");
            assert_eq!(sent(&out), vec![encode(FATAL_ERROR, FATAL_BAD_INIT, 0, b"")], "type {typ}");
            assert!(out.close && p.role == Role::New && p.pending.is_empty());
        }
    }

    /// A second initialisation, an asynchronous one for a session that is not open, and an initialisation that
    /// asks for another sub-address or an older version are refused without a state change.
    #[test]
    fn hostile_out_of_order_initialisation_is_refused() {
        let (out, p) = feed(Role::Sync, INITIALIZE, 0x0100_0000, b"hislip0");
        assert_eq!(sent(&out), vec![encode(ERROR, ERR_TYPE, 0, b"")]);
        assert!(p.role == Role::Sync);
        let (out, p) = feed(Role::Async, ASYNC_INITIALIZE, 1, b"");
        assert_eq!(sent(&out), vec![encode(ERROR, ERR_TYPE, 0, b"")]);
        assert!(p.role == Role::Async);
        let (out, p) = feed(Role::New, ASYNC_INITIALIZE, 9, b"");
        assert_eq!(sent(&out), vec![encode(FATAL_ERROR, FATAL_BAD_INIT, 0, b"")]);
        assert!(out.close && p.role == Role::New);
        let (out, _) = feed(Role::New, INITIALIZE, 0x0100_0000, b"other");
        assert!(out.close);
        let (out, _) = feed(Role::New, INITIALIZE, 0, b"hislip0");
        assert!(out.close);
    }

    /// Program data that adds up past the limit is refused with an error, and what was collected is dropped, so
    /// a peer cannot make the server hold more than MAX_PAYLOAD.
    #[test]
    fn hostile_pending_data_over_the_limit_is_dropped() {
        let mut p = peer(Role::Sync);
        let mut live = vec![Live { id: 1, max_payload: MAX_PAYLOAD }];
        let mut next = 2u16;
        let chunk = Message { typ: DATA, control: 0, param: 1, data: vec![b'A'; MAX_PAYLOAD / 2 + 1] };
        let mut exec = |_: &str| Vec::new();
        let out = on_message(&mut p, &mut live, &mut next, &chunk, &mut exec);
        assert!(sent(&out).is_empty());
        assert_eq!(p.pending.len(), chunk.data.len());
        let out = on_message(&mut p, &mut live, &mut next, &chunk, &mut exec);
        assert_eq!(sent(&out), vec![encode(ERROR, ERR_LARGE, 0, b"")]);
        assert!(p.pending.is_empty() && !out.close);
        // the session is usable afterwards
        let end = Message { typ: DATA_END, control: 0, param: 2, data: b"*IDN?\n".to_vec() };
        let out = on_message(&mut p, &mut live, &mut next, &end, &mut |_| b"OOS".to_vec());
        assert_eq!(out.reply.map(|r| r.payload), Some(b"OOS\n".to_vec()));
    }

    /// `take_message` and `on_message` (HiSLIP on TCP 4880), ADR 0047: return for any bytes, on a new connection, a
    /// synchronous and an asynchronous one; a header is refused only for its prologue or its length; a message taken
    /// is its header and its data and no more; every answer is a whole message; what a peer has pending and the
    /// sessions stay bounded.
    #[test]
    fn hostile_messages() {
        let sync = [
            encode(INITIALIZE, 0, 0x0100_0000, b"hislip0"),
            encode(DATA, 0, 1, b":CHAN1:SCAL 0.5;"),
            encode(DATA_END, 0, 2, b"*IDN?\n"),
            encode(12, 0, 3, b""),
            encode(DEVICE_CLEAR_COMPLETE, 0, 0, b""),
        ]
        .concat();
        let asynchronous = [
            encode(ASYNC_INITIALIZE, 0, 1, b""),
            encode(ASYNC_MAXIMUM_MESSAGE_SIZE, 0, 0, &(1u64 << 20).to_be_bytes()),
            encode(ASYNC_LOCK, 1, 0, b""),
            encode(ASYNC_LOCK_INFO, 0, 0, b""),
            encode(ASYNC_STATUS_QUERY, 0, 0, b""),
            encode(ASYNC_REMOTE_LOCAL_CONTROL, 0, 0, b""),
            encode(ASYNC_DEVICE_CLEAR, 0, 0, b""),
        ]
        .concat();
        let seeds: [&[u8]; 3] = [&sync, &asynchronous, &sync[23..]];
        crate::hostile::run("hislip::take_message", &seeds, 1, |b| {
            for role in [Role::New, Role::Sync, Role::Async] {
                let mut buf = b.to_vec();
                // a session is open: a second connection can join it
                let mut live = vec![Live { id: 1, max_payload: MAX_PAYLOAD }];
                let mut next = 2u16;
                let mut peer = Peer { role, session: 1, pending: Vec::new(), msgid: 0, program: None };
                let mut exec = |c: &str| if c.ends_with('?') { b"OOS,unit".to_vec() } else { Vec::new() };
                loop {
                    let before = buf.clone();
                    let m = match take_message(&mut buf) {
                        Ok(Some(m)) => m,
                        Ok(None) => break,
                        Err(BadHeader) => {
                            let long = u64::from_be_bytes(before[8..16].try_into().unwrap()) > MAX_PAYLOAD as u64;
                            if &before[..2] == b"HS" && !long {
                                return Err("refused a header with the prologue and a length within the limit".into());
                            }
                            break;
                        }
                    };
                    if before.len() - buf.len() != HEADER + m.data.len() || m.data.len() > MAX_PAYLOAD {
                        return Err(format!("a message of {} bytes took {}", m.data.len(), before.len() - buf.len()));
                    }
                    let out = on_message(&mut peer, &mut live, &mut next, &m, &mut exec);
                    for mut frame in sent(&out) {
                        match take_message(&mut frame) {
                            Ok(Some(a)) if frame.is_empty() && a.data.len() <= MAX_PAYLOAD => {}
                            _ => return Err(format!("an answer to type {} that is no message", m.typ)),
                        }
                    }
                    if peer.pending.len() > MAX_PAYLOAD || live.len() > 2 {
                        return Err(format!("{} bytes pending, {} sessions", peer.pending.len(), live.len()));
                    }
                    if out.close {
                        break;
                    }
                }
            }
            Ok(())
        });
    }
}
