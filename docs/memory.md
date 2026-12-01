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
`oos_system::memory::RECOVERY_EXIT_CODE` (75, defined in `ui/system/src/memory.rs`). The ordinary `rcS` loop restarts
the UI. The latch is applied after settings restore and before the first acquisition step, so the saved setup
cannot start acquisition, including an empty source's first record. It survives further process restarts and reboots.
An accepted RUN or Single clears and syncs the latch; failure to clear it leaves STOP in effect.

The growth window uses monotonic time. A blocked frame loop can delay checks, and a sudden allocation spike can
still fail before a check. RSS excludes memory held only by other processes, including the GPU helper. This is
containment, not a leak fix or proof that allocation cannot fail.

## Sizing

The constants leave room for main's large captures. Standard limits allow 125 M samples in total across the
channels (`hal/src/dho/target.rs`): about 477 MiB of floats, or 238 MiB of raw 16-bit words. A previous float record,
its replacement and the input words alone can therefore approach 1192 MiB. The ordinary hardware queue budget is
128 MiB of floats (`QUEUE_SAMPLES` in `ui/src/board/mod.rs`), though it retains one newest record even above that
budget. Deep raw measurement reads are capped at 24 MiB of input (`ui/src/board/policy/deep.rs`). The warning at
1536 MiB leaves space above these working sets, and the hard limit at 2048 MiB leaves another 512 MiB for recovery.
These are budget estimates, not simultaneous allocation bounds; workers, history, allocators and exports add memory.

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
