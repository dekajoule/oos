# Reporting a problem

When something does not work, the scope puts together what a bug report needs in one file: **Menu > System > Report a
problem**. Nothing is sent anywhere: you look at what it holds, save it, and attach it to an issue yourself.

## Making the report

1. Bring the scope into the state that shows the problem: the screen is part of the report.
2. Tap **Menu** at the bottom left, then **Report a problem** in the System group. The menu closes for one picture,
   the report is made, and its page opens with what it holds: each part with its size, the screenshot last.
3. The text of the report contains no serial numbers, network addresses, names or keys: they are taken out before
   anything is written ([what is taken out](https://github.com/dekajoule/oos/blob/main/docs/report.md#redaction)).
   The screenshot shows the screen as it was, with no address in the top bar; a report made while a page with
   addresses or names (Network, Remote services, SSH, Bluetooth, Date and time) or System info is open has none.
   **Show contents** shows the list again.
4. Save it:
   - **Save on USB stick**: into the folder `OOS` of a stick in the front port, as
     `oos-report-20261211-1400.tar` (the date and hour in UTC; `-2` and on for more of the same hour).
   - **Keep on the scope**: under `/oos/reports` on the card, for SSH or SFTP. The scope keeps the last five reports,
     8 MiB at most; the oldest go first.

The report is let go when its page closes; open Report a problem again for a new one.

## Sending it

GitHub does not take a `.tar` file as an attachment, so pack it first on a computer: as a zip (Compress in the
Finder or the Explorer's context menu) or with `gzip oos-report-20261211-1400.tar`, which gives a `.tar.gz` GitHub
takes. Then open a new issue at <https://github.com/dekajoule/oos/issues/new/choose>, choose **Problem report**,
describe what happened, and attach the packed file. You can open the report with any archive tool and read
`report.txt` first; `SHA256SUMS` in it checks the other files.

## What is in it

The version, build and release of OOS, the kernel, the model and the FPGA image (not the serial number), uptime,
memory and load, the state of the acquisition and its counters, the system settings and the current setup (with
names, addresses and passwords taken out), the end of the log, the newest crash record when there is one, and a
screenshot. The time is kept to the hour in UTC. The format is described in
[docs/report.md](https://github.com/dekajoule/oos/blob/main/docs/report.md).
