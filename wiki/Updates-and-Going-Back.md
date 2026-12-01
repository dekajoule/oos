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
Legacy whole-package handoffs write no image before the kexec restart. After a successful install, power-cycle
into the trial start. Acquisition stays off in the install kernel. Automatic warm restart is host-tested, not yet
verified on hardware, and off by default.
Set `update.warm_restart = on` in `/oos/system.conf` to opt in. If the screen stays dark or shows a kernel
panic during the kexec start, switch off at the mains, wait 30 seconds and switch on: the previous OOS build starts
(stock in one-shot mode). Coming from 0.1.0, which installs directly: power-cycle after the install too.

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

**Back to an older build with the USB stick:** the stick install keeps a build in `recovery` that is as new as its
own or newer, writes only the selection and still reports "Upgrade complete". The newer build then starts again. To
write the older build, put an empty file `oos-reinstall.txt` next to the `.GEL` on the stick. Such an install neither
makes nor replaces a rollback image: **System > Roll back update** offers the one an update over OOS made before, if
any, and says "No rollback image kept" when there is none. `oos-install.log` on the stick tells what a run did ("kept, only selected" or written).

Signatures protect against damaged files, not against an attacker: the community key is public. Details: [docs/update.md](https://github.com/dekajoule/oos/blob/main/docs/update.md).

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

Closing a shell log reader no longer aborts `oos-update`: it finishes the update or cleanup and retains the
command result. Further stdout is dropped after an output failure. This is covered by host pipe tests; the
update path still needs acceptance on a unit.

Updates to a capable new image stage its signed candidate in the rollback slot before the kexec test. Recovery
stays intact until that image starts. This replaces any older rollback image; the installed, confirmed image
becomes rollback after the test succeeds. With a trial pending, the update carries the whole package instead.
A staged kexec payload above 90 MiB is refused; a whole package above it is installed with a warning.
Staged installs are host-tested only and still need unit validation.
The transaction and interruption rules are in
[the update reference](https://github.com/dekajoule/oos/blob/main/docs/update.md#staged-handoff).

OOS remembers changed settings automatically once they have stayed unchanged for 10 seconds after startup succeeds.
This also works when OOS starts without a startup screen. Switching off at the mains or a crash before that save
keeps the previous startup settings. If you keep editing, the wait starts again with each change, so the unsaved
changes can be older than ten seconds. Use the power key to save the current settings before switching off. A slow or
stalled storage write delays that shutdown until the write finishes. You can also choose a setup slot and use
**Storage > Save setup**. Automatic startup saving is not yet verified on hardware.
