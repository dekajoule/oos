# ADR 0115: the locked cadence stays on for a view only where it reads as many records as the free run

- Status: proposed
- Date: 2026-12-10
- Category: code

Builds on ADR 0088 (decision 1: the board plans its fill against the screen's steps). Changes the choice of the lock
per view in the draw-pipeline plan, step 3d ("The lock off where it costs records without evening the pictures", the
owner's choice of 2026-12-09 for one batch a step), which no record held so far.

## Context

The locked cadence (#1022) reads one batch a screen step, aimed at that step, its fill held to the step's slot. It
turned off only by two proxies: batches of fewer than four records, or the workers' grant bounding a batch whose read
takes less than a quarter of the step. Measured on 2026-12-10 against main before the lock (records a second, Display
Auto unless named, the generator's 100 kHz square):

- a DHO804, three runs: 1 ch 200 ns/div 10,414 against 18,004 (-42 %), 4 ch 1 us/div with High Res 1,407 against
  2,012 (-30 %), 4 ch 1 us/div plain, Peak, with measurements and again some 3,190 against some 3,800 (-16 to -17 %),
  4 ch 10 us/div 614 against 719 (-15 %); more locked: 1 ch 5 ns/div +6 %, 50 ns/div +10 %, 1 us/div +14 %,
  10 us/div +13 %;
- the DHO924S, one run each, the same image: 1 ch 5 ns/div 13,659 against 14,984 (-8.8 %), 1 ch 1 us/div Dots On 5,141
  against 6,186 (-16.9 %), 4 ch 1 us/div Dots 4,165 against 4,574 (-8.9 %) and Auto 3,675 against 4,450 (-17.4 %);
  more locked only 1 ch 1 us/div Auto under live compression (k 3), 7,991 against 6,921 (+15.5 %). Late before the
  lock 0.8 to 1 % at 4 ch 1 us/div, 0 elsewhere; locked 0 everywhere.

Where a step's batch is bound below what the free run reads back to back (the workers' grant, the frame ring, 1000 per
ratio), one batch a step held to its slot leaves the rest of the step idle: the ring is full before the slot and the
fill holds. The fork yottabytesolutions/oos (v0.2.2) never holds a fill: it plans each fill to end at its slot, but a
full ring ends it at once, and where a batch and the time around it do not fit a screen frame it runs batches back to
back at the least fill. The proxies missed most of the views above; the same view lost on one unit and gained on the
other (4 ch 1 us/div in the cadence model gains locked). The owner relaxed the flicker counter gate: the rates decide,
the goal is parity with the fork by records a second, and 3 % is the cost of the lock agreed per view.

## Decision

After the settings' first eight held reads, a view the proxies do not turn off runs a trial: half a second or more
locked, then as long with the lock off, each window counting the records the intake gives the screen after its checks
(frames 0 and 1 as the edge checks and the rule of #5 left them out) from its third batch on, and starting again after a
gap of more than 0.2 s between two reads (a STOP, a pause of the trigger). The lock stays on for these settings where it
reads at least 97 % of the free run's records a second, or where the free window's late pictures (the screen's count of
`:SYSTem:PIPeline:PICTures?`: a step kept while the workers held a batch not yet drawn) are more than one, or more than
2 % of its steps where 2 % is more than one (from fifty steps on); else it is off. The late pictures are counted until
0.1 s after the free window (some three steps, the free run going on), so that the steps its last batches make late are
in. In a window of half a second, some seventeen steps at 32.5 Hz, that is at most one late picture. Decided once for
the settings (a lock kept on its rate after a second trial: the note of 2026-12-17) and logged with both rates.

## Note, 2026-12-10

The first head of this record decided by the rate alone. On the DHO924S it brought 1 ch 5 ns/div (13,659 to 15,036
records a second), 1 ch 1 us/div Dots (5,141 to 5,817), 4 ch 1 us/div Auto (3,675 to 4,369) and the 4 ch 1 us/div set
(3,595 to some 4,350) back and kept compressed 1 ch 1 us/div Auto locked (some 8,050), late 0 to 0.5 %; but 4 ch
10 us/div went free at 752 against 670 locked with 33.9 % of its pictures late (none locked). The late pictures are
now part of the choice. A window of some seventeen steps cannot tell 2 % from none, so one late picture is allowed in
any case and the 2 % applies only from fifty steps on (main before the lock showed 0.8 to 1 % at 4 ch 1 us/div).

## Note, 2026-12-17

A trial that keeps the lock on its rate, its free window on time, is run once more two seconds later
(`TRIAL_AGAIN_US`), the lock on in between; the lock stays only where the second trial keeps it too (#1216). A trial
that keeps it because the free run's pictures are late decides for good, as before. On the DHO924S after #1213 (RAM
builds, A-B-B-A on one boot, the 100 kHz square on CH1), 6 of 40 visits to the 4 ch 1 us/div views and 2 ch 1 us/div
kept the lock with one trial of 0.98 to 1.03 (locked against free; before #1213 0 of 40, at 0.83 to 0.96) and then read
3,956 to 4,765 records a second, where most free visits read 5,000 to 5,300. Their free windows had read 4,579 to
4,799. 1 ch 1 us/div, which keeps the lock on its rate, read 1.00 to 1.02 in all 16 of its trials of the session, so a
threshold on one pair of windows cannot tell it from those six: 1.03 would turn all 16 off, 0.99 would keep 5 of the
6. (4 ch 10 us/div kept the lock in all 16 of its trials by its late pictures.) With the next logged trial of the same
view standing in for the second, 2 of the 6 stay kept; a second trial makes such a keep less likely, it does not rule it
out. A trial moved later alone, instead of a second one, would help only if the cause is a transient right after the
settings; the log cannot tell that from noise in one pair of windows. A second trial costs a view that keeps the lock
on its rate about 1.3 s more, half of it free, once for its settings. On the DHO924S, a first head of this rule (a
second trial after any keep) against main, A-B-B-A on one boot: main kept the lock in 2 of 40 visits of those dense
views (3,888 and 3,931 records a second where its free visits read some 5,100); with the rule 5 of 40 first trials
kept it (0.975 to 0.988) and every second trial turned it off (0.83 to 0.87), its locked rate 8 to 19 % under the
first's. The rule as written here (no second trial after a keep by late pictures) is not yet verified on hardware.

## Alternatives

- **A fixed rule per view class** (lock only where one step's fill is large against the step): the classes do not
  follow from what the board measures. The DHO924S's 4 ch 1 us/div in Dots read 9 % more locked with a build of
  2026-12-09 and 9 % fewer on 2026-12-10, the DHO804's 16 % fewer; a rule from one unit's numbers is wrong on the
  other, and the cadence model has 4 ch 1 us/div gaining.
- **More batches a step** (K up to three, `ReadCost::split` before the time-bounded fill): read 18 to 24 % below main
  at 1 ch 1 us/div on the DHO924S, and each batch's way comes K times a step; dropped on 2026-12-09.
- **The lock off everywhere** (main before #1022): gives up the views the lock reads faster (1 ch 1 us/div Auto
  +15 %, the DHO804's 1 ch views) and the even pictures where they cost nothing.

## Consequences

A view whose trial keeps the lock reads as before; a view that goes free reads as main did before the lock, with its
scatter of records a picture and its late steps, of which its trial allowed one in its half second. Each new setting
runs about a second of trial before its rate is steady: a bench measures after that (`tools/device-bench.py` settles 6
s). A trigger that changes rate during the trial can tip a near tie; the cost is at most the 3 % either way. Worth a
second look if a view goes free on a unit where its pictures are needed even (the counter gate back) or where the two
windows are too short for its trigger. The trial runs again whenever the settings' stamp moves on, and since #1086 a RUN
after a STOP is a new acquisition with a new stamp even with the settings unchanged: every such RUN costs another trial
of some 1.3 s, half of it on the free path of main before the lock (4 ch 10 us/div: some 0.5 s with about a third of its
pictures late after each RUN, until the lock is back). A known follow-up: keep the decision across a RUN whose settings
are unchanged.

## References

`ui/src/board/dho/hw/plan.rs` (`ReadCost::split`, `ReadCost::trial_read`, `Trial`, `LATE_MOST`,
`TRIAL_DRAIN_US`, `TRIAL_AGAIN_US`), `ui/src/board/dho/hw/batch.rs` (`Left::given`),
`ui/src/stages.rs` (`Pictures::late_of`), the host tests
`cadence_tests.rs::the_lock_stays_only_where_it_reads_as_many_records_as_the_free_run`,
`grant_tests.rs::the_lock_s_trial_keeps_it_only_where_it_reads_as_many_records_as_the_free_run`,
`grant_tests.rs::a_lock_kept_by_one_trial_on_its_rate_stays_only_where_a_second_keeps_it_too` and
`grant_tests.rs::new_settings_run_both_trials_of_their_own`;
[draw-pipeline-plan.md](../../draw-pipeline-plan.md), step 3d; #1022, #998.
