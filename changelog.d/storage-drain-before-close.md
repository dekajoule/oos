Changed:

- Power off and Restart first let a WLAN save, a self-calibration that is writing its files and a USB stick finish,
  for at most 5 s; nothing new is saved from the tap on. What did not finish, or a stick that had to be detached, is
  shown once at the next start, and the card is not made writable again after such a close
  ([Closing the card](docs/boot.md#closing-the-card)).
