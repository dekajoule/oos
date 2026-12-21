# Should OOS support an exclusive workspace mode?

An operator at the bench may want to inspect a file, run a Python calculation or query another instrument
from the scope's panel between measurements. Could OOS let the operator hand the panel to a local workspace
and then return to acquisition? [OOS Lab Preview 1](https://github.com/masaji-ef/oos-lab/tree/v0.1.0-preview.1)
is an external experiment to help answer that question.[^preview]

The cost is explicit. **Acquisition, the web interface and the scope's SCPI service stop for the whole session.**
The prototype replaces the running UI in RAM for one boot. An operator taps **Menu > System > Open Lab**
and confirms with a second tap within five seconds. The external supervisor stops the UI and starts Xorg,
Openbox and the launcher. **Return to OOS** ends the session and restarts the scope UI.

## How this differs from an add-on

[ADR 0056](../adr/code/0056-add-ons-run-outside-the-core-and-use-a-stable-extension-interface.md) keeps
`oos-ui` running as the parent of an add-on. An analyser page can use that model while acquisition continues.
This experiment gives another process exclusive use of the panel. It cannot provide measurements during
the switch and does not implement the add-on interface discussed in [#206](https://github.com/dekajoule/oos/issues/206).

The prototype needs a privileged supervisor and X server. Applications run as a separate user with a shared
network. There is no add-on grant protocol, signed installation flow or enforced per-application memory budget.
None of these components or their dependencies are included in this documentation change.

## Evidence and open questions

Verified on one DHO804 identified by OOS as a DHO824, using a local build based on `43b31b24`. Scripted taps
opened the workspace, Alacritty reported Mali-T860 with Panfrost, and the scope resumed acquisition and
answered an SCPI identification query after exit. Input tests used simulated taps and a virtual USB keyboard.
The [test notes and screenshots](https://github.com/masaji-ef/oos-lab/blob/v0.1.0-preview.1/docs/preview.md)
can be reviewed without installing anything.

- Should the experiment stay in a separate project, with no change to OOS?
- Would the loss of acquisition and remote control rule out such a mode even with explicit confirmation?
- If a handover is worth exploring, who should own recovery if the workspace or its supervisor fails?

[^preview]: **Development preview.** The code is under development and has only been partially tested.
    This is groundwork for a possible future feature. Physical input, other models, measurement accuracy
    after return, long runs and failure recovery remain unverified.
