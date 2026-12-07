Changed:

- Web remote: every request it does not take is answered and logged: a request head over 16 KiB gets 431, more than
  eight requests at once (six from one client address) get 503 instead of a closed connection, and an answer the
  scope has no room for gets 503 (409 when it is larger than 64 MiB, such as `/wave.bin` of a very long record). The
  answers of the remote services share one memory budget apart from the acquisition's
  ([Remote Control](wiki/Remote-Control.md)).
