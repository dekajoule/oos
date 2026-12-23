# OOS Lab preview: handing the panel to local tools between measurements

Suppose a bench has a scope and a networked signal generator, but no laptop beside them.
Between captures, the operator wants to query the generator, calculate the next test frequency in Python
and return to the scope. [OOS Lab Preview 1](https://github.com/masaji-ef/oos-lab/tree/v0.1.0-preview.1)
explores whether that workflow is worth giving up the live display for.[^preview]

**Acquisition, web control and the scope's SCPI service stop for the entire workspace session.**
A test that must keep recording or serving remote clients cannot use this mode. The experiment is external.
This note adds no menu entry, software dependency or image change to OOS.

## Where the boundary lies

[ADR 0056](../adr/code/0056-add-ons-run-outside-the-core-and-use-a-stable-extension-interface.md) puts
`oos-ui` in charge of add-ons. A live measurement, decoder or analyser page belongs on that path.
Lab needs the panel for another application. It stops the very process that would supervise an add-on.
It therefore cannot implement the example requested in [#206](https://github.com/dekajoule/oos/issues/206).

The narrow question for OOS is whether to support giving up and reclaiming the display at all.
The window manager, packages and launcher can remain external regardless of that decision.

## Components in the external preview

| Component | Responsibility |
| --- | --- |
| [Host tools][host] | Build an Alpine 3.23 ARM64 filesystem and a patched UI from pinned OOS sources. Stage them in RAM over SSH and check the original UI's SHA-256 before activating the replacement. |
| [Menu patch][menu] | Add **System > Open Lab** to the temporary UI. Check for shutdown, calibration or update activity and require a second tap within five seconds. |
| [Supervisor][supervisor] | Serialise sessions, check dependencies and trial status, stop the scope UI, start the workspace and attempt to restore the UI on exit. |
| [Display session][session] | Run Xorg on the panel with TCP listening disabled. Use evdev for input and Mesa/Panfrost for graphics. Start the user session as `lab`. |
| [Launcher][launcher] | Openbox manages windows. A Tcl/Tk panel launches tools, switches windows and resizes Alacritty to keep the prompt visible above the touch keyboard. |
| [Tools][tools] | Shell, Python, Midnight Commander, calculator, process monitor and a text SCPI client. The client talks to an **external** instrument over TCP and reads one line per query. |

## What happens during a switch

1. **Enable for this boot.** The host uses the existing `OOS_UI` override in
   [oos-ui-loop](../../rootfs/initramfs/bin/oos-ui-loop) to run a temporary UI. Enabling the menu itself
   restarts the scope UI. Save captures before enabling it or entering Lab.
2. **Enter.** The first tap warns about the interruption. On confirmation, the supervisor checks that no
   update trial is pending. It sets the UI loop's stop marker, stops the UI and waits up to about ten seconds
   for both processes to exit. If they remain active, it abandons the switch instead of starting Xorg.
3. **Work.** The session uses the existing kernel, a chroot, private mount and PID namespaces and a shared
   network. Changes survive closing Lab within this boot. Export files before power-off.
4. **Return.** **Return to OOS** ends the session. The supervisor switches back to the scope console,
   clears the marker and restarts the UI loop if needed. The host can also request exit over SSH.
   A power cycle discards the RAM environment and restores the original boot path.

The supervisor and X server run as root. The namespace setup is insufficient for untrusted programs.
There is no signed add-on installation, grant enforcement or per-app resource budget. The stop marker and
exit handler help with an orderly return. They cannot guarantee recovery if the supervisor itself dies.

## What was measured

One physical DHO804 identified as DHO824 in OOS ran a local build based on `43b31b24`.
The [screenshots and test notes][notes] are available for review without installation.

| Check | Observation | Limit |
| --- | --- | --- |
| Entry and return | Scripted menu taps opened Lab. After exit, acquisition resumed and the scope answered an SCPI identification query. | No comparison of settings, signal accuracy or capture state across the switch. |
| Panel and input | On the 1024 × 600 panel Alacritty resized from 1024 × 536 to 1024 × 276 and back. A command ran as UID 1000. | XTEST taps and a virtual USB keyboard only. |
| Graphics | Xorg reported Glamor acceleration and Alacritty reported Mali-T860 with Panfrost. | No throughput or latency benchmark. |
| Storage | The host built a 128 MiB compressed archive. The unpacked filesystem occupied about 352 MiB in RAM on the unit. | Package versions can change between builds. |
| Processes | One terminal session showed RSS of 74 MiB for Xorg, 77 MiB for Alacritty, 15 MiB for Openbox and 13 MiB for the launcher. | One sample. Shared pages can be counted more than once. These numbers must not be added to the filesystem size as a total. |

## Decision and next experiment

Keeping the prototype external leaves the scope's normal operating model intact. If an explicit handover
seems useful, the next experiment could test just the handover with a small local program. Before proposing
a core change, the experiment should answer three questions.

- Can entry be refused reliably while the scope is busy or a remote client depends on acquisition?
- Can an independent owner recover the panel after startup failure, application exit or supervisor loss?
- After repeated switches, do the channel settings, trigger state and measured reference signal still agree?

[^preview]: **Development preview.** The code is under development and only partially tested. This is
    groundwork for a possible future feature. Physical input, other models, long runs and fault recovery
    remain unverified.

[host]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/lab
[menu]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/menu.patch
[supervisor]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/supervisor
[session]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/root/usr/local/bin/session
[launcher]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/root/usr/local/bin/launcher.tcl
[tools]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/root/usr/local/bin/scpi
[notes]: https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/docs/preview.md
