Added:

- With the hardware watchdog switched on (`boot.watchdog = on`), the kernel's record of a panic or an oops is kept
  in `/oos/crash` at the next start, counted once among the screen's crashes, and named on the start-up screen as
  a **Crash record** ([crash archive](docs/boot.md#crash-archive)).
