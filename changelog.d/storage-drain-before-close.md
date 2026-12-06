Changed:

- Power off and Restart first let a WLAN save, a self-calibration that is writing its files and a USB stick finish, for
  at most 5 s (what is still out then does not start another write); nothing new is saved from the tap on (a
  screenshot, a Save action, a running log and SSH keys included; a settings change stays in RAM), and the startup
  setup gets the same 5 s. What did not finish, or a stick that had to be detached, is shown once at the next start,
  and the card is not made writable again after such a close, also not by a failed kexec start of an update ([Closing
  the card](docs/boot.md#closing-the-card)).
