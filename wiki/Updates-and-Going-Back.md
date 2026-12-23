# Updates and going back

## Installing an update

If the running image lacks safe kexec teardown support, the updater writes the checked image directly and asks
for a power-cycle after installation. Keep power connected until it reports completion.

After a process memory (RSS) exit, acquisition stays stopped across restarts until an explicit RUN or Single after memory recovery. See [[Troubleshooting]].

Take `oos-<version>.oosupd` from the [latest release](https://github.com/dekajoule/oos/releases/latest), or build a
package yourself (`boot/out/oos-dev.oosupd`, [[Building]]). Open `http://<scope>:8080/update` and choose the file, or:

```sh
curl --data-binary @oos-<version>.oosupd http://<scope>:8080/update
```

The scope first restarts into the new build by itself (kexec), and the new build installs itself from there;
a capable candidate is first verified, written to the rollback slot and read back while recovery stays intact.
Legacy whole-package handoffs write no image before the kexec restart. After a successful install the scope restarts
by itself into the new build's trial start, and the new build confirms itself about 20 seconds after its start-up:
nothing to do, and no message on the screen. On a DHO924S that took about two to two and a half minutes from the
install. **Leave the scope on until the new build has confirmed itself** (System > Update shows it): switching it off
and on before that counts as a failed start of the new build. Stock starts next (in Persist mode too), and the next
OOS start goes back to the build before, so the update is lost. The automatic restart ran on DHO924S units only so far;
on a DHO800 it is not yet verified on hardware.

To have the scope wait for you instead, set `update.warm_restart = off` in `/oos/system.conf` (exactly `off`: `OFF`,
`0`, `false`, `no` or an empty value keep the automatic restart). Then, and also when the
automatic restart fails, the screen says "The update is installed" and "OOS storage is closed: switching off now is
safe": switch off at the mains, wait 30 seconds and switch on, into the trial start. If it says instead that the
storage could not be closed, wait one minute before switching off. The install start runs the new build's own start-up, so an update to an older build
(a downgrade) ends the way that build's own install start does. Updating to 0.3.0-rc.1 shows a blinking shell prompt
at that point instead (no oos-ui, no network), unless `update.warm_restart = on` was set: the install has ended.
Switch the scope off at the mains, wait 30 seconds and switch it on; the new build starts if it was installed
(`oos-update status` shows the last event). Acquisition stays off in the install kernel. A kernel command line with a
malformed [install word](https://github.com/dekajoule/oos/blob/main/docs/update.md#install-word) starts normally
instead, without installing. If the screen stays dark or shows a kernel panic during the kexec start, switch off at
the mains, wait 30 seconds and switch on: the previous OOS build starts (stock in one-shot mode). Coming from 0.1.0,
which installs directly: power-cycle after the install too.

A kexec start that was cut by a reset or hung leaves a short note for the next start (host-tested, not yet verified on
hardware): `oos-update status` has a line `last kexec` and System > Update a short one, saying whether the load
failed, the start ended before the jump, the new kernel reported, or nothing was heard after the jump. The note
(`/oos/update/kexec-evidence.0`, the two before it as `.1` and `.2`, 48 KiB at most) holds the sizes, times and the tail of the
[kexec tool's output](https://github.com/dekajoule/oos/blob/main/docs/update.md#kexec-evidence); the kernel command
line and file paths are not kept in it.

**From 0.1.6 or older, install 0.1.7 first** (its file is in the [0.1.7 release](https://github.com/dekajoule/oos/releases/tag/v0.1.7)), then the latest. From 0.1.8 on the image brings another device tree (the GPU and the video encoder on). 0.1.7 and later start such an image by kexec with its own tree before they install it; 0.1.6 cannot and refuses it. The USB stick ([[Installation]]) writes a version newer than the card's directly; for an older one see below.

**From 0.1.13 or older to 0.1.14 or later, not over the web page:** the package (47 MB) is larger than the restart into
a new build of 0.1.13 and older can carry, and the web page's install ends in a kernel panic (nothing is written;
switch off at the mains and on again, and the old build starts). Install it from a shell on the scope (SSH, or telnet
in 0.1.13) with `--no-kexec`, which writes the image directly:

```sh
oos-update install /mnt/usb/oos-0.1.14.oosupd --no-kexec             # dry run: checks it, writes nothing
oos-update install /mnt/usb/oos-0.1.14.oosupd --no-kexec --execute   # writes it
```

The package can stay on a USB stick in the front port, which OOS mounts at `/mnt/usb`; copying it to `/tmp` first
needs SCP or SFTP on the computer. Then switch off at the mains, wait 30 seconds and switch on: that start is the
trial of what runs after the start-up scripts. Unlike the web page's install, this direct install has no safety net
before them: a new build whose kernel panics or hangs that early starts again on every power-on, and the card has to
come out ([[Installation]], "On a second card"). This way has not been tried from 0.1.13 on a unit yet; it is the
path 0.1.13 already has for packages without a kexec trial. The other way is the USB stick install of the stock
system ([[Installation]]). From 0.1.14 on, updates over the web page carry packages of this size again.

The new build runs on trial. If it crashes in a loop or never becomes stable, the previous image is written back.
**System > Update** shows the state, **System > Roll back update** (or `oos-update rollback --execute` in a shell)
returns to the previous image.

**A saved WPA3-only WLAN network and an older build:** builds before the one that brought WPA3-only networks cannot read
such an entry and then start WLAN with no saved networks at all, WPA2 ones included; the first join there replaces the
list on the card. Before you go back to such a build, forget the WPA3-only network (System > Network > Forget WLAN
network). The automatic return after a failed trial does the same, so on a scope reached only over WLAN keep Ethernet or
a WPA2 network at hand while a new build is on trial. Details: [docs/wlan.md](https://github.com/dekajoule/oos/blob/main/docs/wlan.md).

**Back to an older build with the USB stick:** the stick install keeps a build in `recovery` that is as new as its
own or newer, writes only the selection and still reports "Upgrade complete". The newer build then starts again. To
write the older build, put an empty file `oos-reinstall.txt` next to the `.GEL` on the stick. Such an install neither
makes nor replaces a rollback image: **System > Roll back update** offers the one an update over OOS made before, if
any, and says "No rollback image kept" when there is none. `oos-install.log` on the stick tells what a run did ("kept, only selected" or written).
The stick install runs in the stock system and cannot update what OOS remembers about its updates. At the next OOS
start, OOS notices that the card holds another build than the one it installed last: **System > Update** then shows
`Recovery -` and, as its last line, that recovery no longer holds the build installed before (the same build written
again stays known), and the next update takes any build without asking for a downgrade. Host-tested, not yet
verified on hardware
([recovery check at start](https://github.com/dekajoule/oos/blob/main/docs/update.md#recovery-check-at-start)).
Before you hand the card to another system that shares this layout, `oos-update leave` in a shell makes OOS forget
its installed build and rollback image; nothing on the card changes.

Signatures protect against damaged files, not against an attacker: the community key is public. Details: [docs/update.md](https://github.com/dekajoule/oos/blob/main/docs/update.md).
The web page's answer and `oos-update install` say on a line of their own whether a package is a release of
dekajoule/oos (`provenance: release v...`) or not; a package that claims to be a release and is not is refused.
**System > Update** says under Recovery whether the installed build is a checked release.
`update.releases_only = on` in `/oos/system.conf` takes only releases
([release statement](https://github.com/dekajoule/oos/blob/main/docs/update.md#release-statement)).

**Release candidates:** before a release, a release candidate (`v0.3.0-rc.1`) can come out on the
[releases page](https://github.com/dekajoule/oos/releases), marked "Pre-release", for those who want to try the release
before it is one. The [latest release](https://github.com/dekajoule/oos/releases/latest) is never a candidate unless the
maintainer makes one latest on purpose. A candidate installs like a release. Its update package
(`oos-0.3.0-rc.1.oosupd`, over the web page or `oos-update install`) says `provenance: release v0.3.0-rc.1 of
dekajoule/oos`; the USB stick's `.GEL` carries no release statement, as in every release, so check it on a computer
against `SHA256SUMS` before you install it. The final release goes over a candidate like any newer build. Going back
from the final release to a candidate is going back to an older build: `oos-update install FILE --downgrade --execute`
in a shell, or `oos-reinstall.txt` with the USB stick (below)
([release candidates](https://github.com/dekajoule/oos/blob/main/docs/update.md#release-candidates)).

## Going back to stock

Use the whole SD card in a reader; see
[card target checks](https://github.com/dekajoule/oos/blob/main/docs/boot.md#medium).

Boot selection changes only its four bytes, after checking the stock layout and byte limits; `misc` is left alone.
Early one-shot disarm also restores stock through a guarded shell fallback if the updater fails or is missing.
The host selector preserves the rest of the sector for raw readers. These checked write paths are host-tested,
not yet verified on hardware.

- **One-shot mode:** switch off and on. **System > Back to stock** says the same.
- **Persist mode:** **System > Boot mode > One-shot**, then switch off and on. Or, with the card in a reader:
  `sudo python3 boot/switch.py stock /dev/rdiskM --execute`
- **For good:** put your original card back. After an install without opening the scope there is no original card in a
  drawer: OOS stays in `recovery` and does nothing there. Putting the stock `recovery` back needs the card in a reader
  and `OOS-rescue/recovery.bin` from the stick, a dry run first, then the same with `--execute`:
  `sudo python3 boot/card-install.py restore /dev/rdiskM --backup OOS-rescue/recovery.bin`

OOS never writes the FPGA flash, `/rigol/data` or the `uboot`, `trust` and `parameter` partitions.

## When OOS cannot be reached

Use this table when neither the OOS screen nor its network (web page, SSH, SCPI) answers, so **System > Update** and
**Roll back update** are out of reach. Switch off at the mains, wait 30 seconds and switch on, then go down the table
and take the first row that matches. **Check USB first:** connect a computer to the scope over USB and see whether
it lists a Rockchip device 2207:330c (`lsusb` on Linux, System Information on macOS). That row comes before the
screen rows whatever the screen shows, because a loader that refused the image can leave the Rigol logo on screen.
Each row says how its explanation is known, what the route needs and what shows that it worked. What the stock
loader does is in
[How the stock loader chooses](https://github.com/dekajoule/oos/blob/main/docs/boot.md#how-the-stock-loader-chooses).

With `boot.watchdog = on` in `/oos/system.conf` (off by default, not yet verified on hardware) OOS restarts by
itself 10 s after a kernel panic, and the hardware watchdog restarts a scope that hangs; the restart starts what the
boot selection holds (stock after a one-shot start). After three panic restarts within 10 minutes the next panic stays
on the screen until you switch off
([watchdog and panic restart](https://github.com/dekajoule/oos/blob/main/docs/boot.md#watchdog-and-panic-restart)).

With `data.journal = on` in `/oos/system.conf` (off by default, not yet verified on hardware) the next start adds a
journal to a data area that an earlier build made, so that switching off while a setting is saved does not leave it
unmounted until it is repaired by hand; a data area that OOS formats from now on has one already. Your files stay, a
power cut during the change is taken up at the next start, and if the change fails the data area is used as it was;
remove the line again to stop further tries
([the journal](https://github.com/dekajoule/oos/blob/main/docs/boot.md#oos-start-up-after-the-kernel-rcs), "Journal").

With `boot.card_bus = sdr104` in `/oos/system.conf` (off by default, not yet verified on hardware) each start tries
the boot card in SDR104 by restarting the installed build by kexec; the installed image stays at high speed. A
start that hangs in that trial is followed, after a power cycle or the watchdog, by the stock Android first (OOS puts
the stock selection back at every start); you start OOS again from there, and it runs at high speed. That is assumed
from the one-shot rule, not yet verified on hardware. After 2 failed trials of a build its starts stay at high speed
(System > System info, `Card bus asked`) until you remove the line. An update is
refused in a trial start: power-cycle first
([the SDR104 trial](https://github.com/dekajoule/oos/blob/main/docs/boot.md#the-sdr104-trial-receipt)).

Before you write anything to a card, keep what you have: the `OOS-rescue` folder of a USB stick install (your
calibration and the stock `recovery`), and on a card route the image of the original card
([backing up the card](https://github.com/dekajoule/oos/blob/main/docs/sdcard-backup.md)). In the table, `rdiskM` is
the whole card in a reader (`/dev/sdX` on Linux), checked twice before every write; each command first runs without
`--execute` (a dry run) and then with it.

| What you see | What it means | Route | Needs | It worked when |
|---|---|---|---|---|
| A computer lists a Rockchip device 2207:330c, whether the screen is dark or shows the Rigol logo | The loader refused the image in `recovery` and found no stock copy in `backup` ([image refusal](https://github.com/dekajoule/oos/blob/main/docs/boot.md#image-refusal), verified on the unit) | Card in a reader: `sudo python3 boot/switch.py stock /dev/rdiskM --execute`. If the stock `recovery` is needed: `sudo python3 boot/card-install.py restore /dev/rdiskM --backup OOS-rescue/recovery.bin --execute` (or the `backups/recovery-<date>.bin` of a card install) | The card in a reader, the rescue set | The stock system starts |
| The stock system (the Rigol screen with its menus) | OOS is one-shot and this start is stock ([How OOS starts](https://github.com/dekajoule/oos/wiki/Installation#how-oos-starts)); or an OOS start was never confirmed, which leaves the stock selection (seen on the unit); or the loader refused the OOS image and started the stock copy in `backup` ([image refusal](https://github.com/dekajoule/oos/blob/main/docs/boot.md#image-refusal)) | To run OOS again: the same install from the stock system (Storage > Upgrade with the `.GEL` on a stick). When `recovery` holds an OOS image the loader takes, it writes only the selection; when the stick's build is newer than the card's, or an empty `oos-reinstall.txt` lies next to the `.GEL`, it writes the stick's build too, also over an OOS build `recovery` would take ([docs/install-usb.md](https://github.com/dekajoule/oos/blob/main/docs/install-usb.md)). With the card in a reader, only the selection: `sudo python3 boot/switch.py oos /dev/rdiskM --execute` | The install stick (`oos-install.log` on it says what a run wrote), or the card in a reader | The next power-on shows the OOS start-up screen. If it falls back to stock every time, the image is refused: download or build it again, and read `oos-install.log` |
| OOS's start-up screen stops at a step, or "Start-up stopped" | A hardware step failed, or OOS was restarted without a real power cycle. The start is not confirmed, so the next power-on starts stock, in persist mode too ([boot mode](https://github.com/dekajoule/oos/blob/main/docs/update.md#boot-mode); stock after an unconfirmed start was seen on the unit) | Switch off at the mains, wait 30 seconds, switch on. If it stops again, the power-on after that starts stock | Nothing | The stock system starts. Then see [[Troubleshooting]] for the step that failed |
| A dark screen or a kernel panic during an update's restart into the new build | The kexec start of the new build failed; nothing of it has been confirmed ([trial start](https://github.com/dekajoule/oos/blob/main/docs/update.md#trial-start-by-kexec)). A panic that left the old build was seen with 0.1.13's oversized package (above); other failures are not yet verified on hardware | Switch off at the mains, wait 30 seconds, switch on | Nothing | The previous OOS build starts, or stock in one-shot mode |
| The Rigol logo stays on every power-on, no USB device, nothing else | Possibly the OOS kernel hangs before its first script runs, which leaves OOS selected (assumed from the boot design, not verified on the unit). Nothing on the screen tells this apart from an earlier stop | First the read-only check: take the card out, back it up, and read the selection with `sudo python3 boot/switch.py show /dev/rdiskM`. If it shows OOS selected, `sudo python3 boot/switch.py stock /dev/rdiskM --execute`. On the second-card route, putting the original card back does the same. If the selection does not explain it, go to the last row | The card in a reader (on an install from the stick this means opening the scope); help from someone who can open the scope safely if you cannot | The stock system starts with the card back in. Install a working image before you select OOS again |
| A dark screen, no logo, no USB device, and two power cycles change nothing | Nothing visible tells the boot stage apart | Stop here and escalate. Do not write to the card. Take it out, image it whole and check the selection with `sudo python3 boot/switch.py show /dev/rdiskM`. Bring that output, `oos-install.log` and the release you installed to an issue or to someone with a bench | The card in a reader for the backup and the `show` only; for more, bench help: the loader's messages are on the serial console ([serial console](https://github.com/dekajoule/oos/blob/main/docs/boot.md#serial-console)) | Someone with the backup and the selection's state can name the next step |

Going back to stock for good without a card reader, a clearer explanation of what the stick install leaves on the
card, and why roll back can say "No rollback image kept" after a stick install are open in issues
[#612](https://github.com/dekajoule/oos/issues/612), [#613](https://github.com/dekajoule/oos/issues/613) and
[#577](https://github.com/dekajoule/oos/issues/577).

Closing a shell log reader no longer aborts `oos-update`: it finishes the update or cleanup and retains the
command result. Further stdout is dropped after an output failure. This is covered by host pipe tests; the
update path still needs acceptance on a unit.

Updates to a capable new image stage its signed candidate in the rollback slot before the kexec test. Recovery
stays intact until that image starts. This replaces any older rollback image; the installed, confirmed image
becomes rollback after the test succeeds. With a trial pending, the update carries the whole package instead.
A staged kexec payload above 90 MiB is refused; a whole package above it is installed with a warning.
If power is lost after the new image was fully written but before OOS was selected, the next power-on starts stock.
Starting OOS by hand then counts as a trial. The trial leaves stock selected if it hangs, unless you selected OOS
by hand during the trial (`oos-boot-oos-again`). After a successful trial, persist mode selects OOS; one-shot mode
does not, so stock stays selected unless you selected OOS by hand. When recovery has to be rewritten during rollback,
stock is selected before writing and the previous OOS image can be selected after it is read back and verified.
If the install that follows the kexec start fails, OOS reads the card to decide what to do, not the error text. A
`recovery` image that was written and read back whole is kept, also when saving the update state failed afterwards:
the rollback slot stays and the next start counts it as a trial. A write that did not finish is reconciled back: the
previous build is written to `recovery` again. If the card cannot be read to settle this, nothing is changed and the
next OOS start tries again. Only the failed update's own kexec restart is cleared: another update prepared in the
moment between the failed install and this check keeps its restart, and the message names it. This is covered by host
tests only; it has not been verified on a unit.
Staged installs are host-tested only and still need unit validation.
The transaction and interruption rules are in
[the update reference](https://github.com/dekajoule/oos/blob/main/docs/update.md#staged-handoff).

OOS remembers changed settings automatically once they have stayed unchanged for 10 seconds after startup succeeds.
This also works when OOS starts without a startup screen. Switching off at the mains or a crash before that save
keeps the previous startup settings. If you keep editing, the wait starts again with each change, so the unsaved
changes can be older than ten seconds. Use the power key to save the current settings before switching off. A slow or
stalled storage write delays that shutdown until the write finishes. You can also choose a setup slot and use
**Storage > Save setup**. Automatic startup saving is not yet verified on hardware.
