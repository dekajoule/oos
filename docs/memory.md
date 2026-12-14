# Process memory (RSS) containment

The device frame loop reads its own `VmRSS` from `/proc/self/status` once a second. Above 1536 MiB it logs and shows
one warning per crossing. Above 2048 MiB it logs and requests the existing acquisition STOP once. RUN and Single
are inhibited while RSS is rising or awaiting a stable sample. Two consecutive available samples no more than two
seconds apart with non-increasing RSS permit an explicit RUN or Single, even above 2048 MiB; a sample below 1536 MiB
also permits recovery. A sample crossing both thresholds emits the warning and STOP together. The acquisition gate
stays held after RSS recovery until the user requests RUN or Single. AUTO, returning to live and other automatic RUN
assignments cannot clear it. Rejected arms of an empty stored or SIM source do not request recovery.

STOP retains the last records, history (including LA words), segmented history and the deep working set. Stable
retained RSS never causes an exit, even above the hard limit. An exit requires sampled RSS to keep strictly rising
above 2048 MiB for the whole five-second window while STOP is in effect. A plateau, fall, sample at or below the hard
limit, unavailable sample or polling gap longer than two seconds breaks that window. The next rise starts a new
window. Renewed growth above the hard limit stops acquisition again. A refused RUN shows a toast. The soft limit
controls warnings and immediate RUN recovery; it is not the leak threshold.

Before a memory exit, the UI atomically saves `/oos/memory-stop` and syncs the file and its directory. If saving
fails, it logs the error and stays stopped. On success it closes normally and exits with
`oos_system::memory::RECOVERY_EXIT_CODE` (75, defined in `ui/system/src/memory.rs`). The ordinary restart loop
(`oos-ui-loop`) restarts the UI and counts the exit as one abnormal exit in its [exit ledger](#exit-ledger). The
latch is applied after settings restore and before the first acquisition step, so the saved setup cannot start
acquisition, including an empty source's first record. It survives further process restarts and reboots.
An accepted RUN or Single clears and syncs the latch; failure to clear it leaves STOP in effect.

The growth window uses monotonic time. A blocked frame loop can delay checks, and a sudden allocation spike can
still fail before a check. RSS excludes memory held only by other processes, including the GPU helper. This is
containment, not a leak fix or proof that allocation cannot fail.

## Exit ledger

`oos-ui-loop` (`rootfs/initramfs/bin/`) runs oos-ui, from rcS and again after a failed kexec start. It records every
exit with a status other than 0 in a ledger kept by `oos-ui-exits`: an error exit, exit 75 from memory recovery, and a
signal (128 + its number) alike. The count is the number of abnormal exits since the last run that lasted 600 s of
uptime. Such a run clears the ledger when it ends, or after 600 s while it still runs, so a later power cut keeps it
clear. A run cut by a power loss or a panic is not counted as an exit. A kernel panic or oops counts once through the
crash archive instead, when `boot.watchdog = on` ([crash archive](boot.md#crash-archive)). There is no wall clock;
the loop notes the uptime at each start, to tell how long the run lasted.

- The file is `/oos/oos-ui.exits` while `/proc/mounts` shows `/oos` writable, else `/tmp/oos-ui.exits`. One line per
  exit: `exit BOOT_ID UPTIME STATUS`, with the boot id and the uptime in seconds at the exit. Damaged lines are
  ignored, and only the newest nine are kept.
- `oos-crash-save` adds `panic BOOT_ID UPTIME KEY` before the first start of oos-ui, for a record of the last start it
  archived in `/oos/crash/<n>-<record time>-<KEY>` (`oos-ui-exits panic KEY`). It counts as one abnormal exit. A
  second `panic` with the same key adds nothing while the first entry is in the ledger, and the archive's `counted`
  file keeps a later start from counting it again. `/oos/crash` holds at most 1 MiB.
- Writers hold `flock` on `/tmp/oos-ui.exits.lock`, write a new file, rename it over the old one, and `sync` on `/oos`.
  The file is written only when an entry comes or goes, so a start without a crash writes nothing.
- A stop on purpose (`touch /tmp/oos-ui.off`, as `oos-update` does before a kexec start) ends the loop without a write
  and is not counted. Before a kexec start `oos-update` also stops the loop itself with SIGTERM, which ends it at once
  in the wait before a start, so the loop that a failed kexec start launches again is the only one.
- Restarts follow 2 s after an exit. After the third abnormal exit in the count, the next start waits 10 s, and from
  the fourth on 30 s. Each slowed restart logs one line in `/tmp/oos-ui.log`.
- While `/oos/update/state` names a trial, the delay stays at 2 s. The update watcher counts the restarts and decides
  as before ([trial rules](update.md#trial-rules-ooshalupdatejudge)).
- If the ledger cannot be read or written within 10 s, the loop logs that and restarts as without it. A missing or
  read-only `/oos` never slows the restarts down by itself.
- `tools/device-deploy.sh` stops the loop by its process name as well: SIGTERM every second, SIGKILL after 10 s, and
  `/tmp/oos-ui.off` stays set when the loop is still there after 15 s. `--restore` starts `/bin/oos-ui-loop` again.
- From the third abnormal exit in the count on, outside a trial, `oos-ui-loop` starts oos-ui with `--safe`: default
  settings, and the saved setup on the card set aside as `oos-ui.setup.bad` when `/oos` is mounted writable, the
  update state can be read and no update trial is pending; otherwise the card's copy stays and that run keeps its
  setups in RAM only ([startup setup storage](architecture.md#automatic-startup-setup-storage)). A setup that makes
  oos-ui crash at start-up therefore costs three starts, not every start. `limit_args` in `oos-ui-loop` is the one
  place that adds it.

`tools/tests/test_ui_loop.py` runs the loop with a fake oos-ui that exits with scripted statuses and signals, and with
injected uptime and boot id. It also covers faults in the ledger's write, rename and sync, a trial, a stop on purpose,
the process name the watcher must not mistake for oos-ui, and the deploy stop while the loop waits before a restart.
The loop on a unit is **not yet verified on hardware**.

## Sizing

The constants leave room for main's large captures. Standard limits allow 125 M samples in total across the
channels (`hal/src/dho/target.rs`): about 477 MiB of floats, or 238 MiB of raw 16-bit words. A previous float record,
its replacement and the input words alone can therefore approach 1192 MiB. The ordinary hardware queue budget is
128 MiB of floats (`QUEUE_SAMPLES` in `ui/src/board/mod.rs`), though it retains one newest record even above that
budget. Deep raw measurement reads are capped at 24 MiB of input (`ui/src/board/policy/deep.rs`). The warning at
1536 MiB leaves space above these working sets, and the hard limit at 2048 MiB leaves another 512 MiB for recovery.
These are budget estimates, not simultaneous allocation bounds; workers, history, allocators and exports add memory.
The replies of the remote services are counted apart, in their own account of at most about 145 MiB
(`oos_system::replies`, [network.md](network.md) 4); neither account counts the other's memory. The web server's
requests being read add at most about 137 MiB ([http.md](http.md#memory-and-service-bounds)). Together with the
working sets above: about 1192 + 145 + 137 = 1474 MiB, under the warning at 1536 MiB.

On main `7c184205`, a host release build replaying 125 M synthetic zero-valued 16-bit samples with the DHO804
model peaked at about 965 MiB RSS on macOS (`resource.getrusage(RUSAGE_CHILDREN).ru_maxrss`). The script requested
`frames 2` after its initial frame, then quit. This exercises a real full-record path and shows why a 1024 MiB
hard limit leaves little headroom. It does not measure Linux acquisition, the GPU helper or simultaneous analysers.

The DHO800 memory capacity is about 4 GB, verified in the teardown evidence linked from
[the hardware reference](hardware/datasheets.md). The public device tree describes about 3.84 GiB in its two CPU
memory banks, before Linux reservations (`kernel/dts/rk3399-rigol-dho900.dts`). A 2 GiB process limit leaves about
1.84 GiB for the kernel, initramfs, other processes and reserved buffers. Suitability under sustained acquisition
on a DHO804 is **not yet verified on hardware**. The guard uses constants because there is no existing memory-policy
settings group; measurement setups and network service switches do not belong to this policy.

## Verification

`ui/system/tests/memory.rs` supplies fake RSS and monotonic times. It covers warning and STOP crossings, stable
retained RSS above both limits, the strict RUN recovery boundary, rising RSS above the hard limit for five seconds,
plateaus, falls, missing samples, polling gaps and sampling cadence. No test depends on machine speed.
The host tests in `ui/src/main.rs` run the same startup and containment functions as the device loop. They check
RUN inhibition, latch write failure and repeated restarts with a saved RUN setup. A hardware source with simulated
shared state publishes no acquisition request until RUN. The existing host soak test (`ui/src/soak.rs`) checks a
separate property: retained allocations reach a plateau. Real acquisition and the lowered-threshold recovery path
on a DHO804 are **not yet verified on hardware**.
