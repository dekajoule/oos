Fixed:

- When the screen program stops during a Power off or Restart and starts again without a close behind it, USB sticks
  are mounted again; when a close that failed is behind it, sticks stay unmounted and the card takes no writes until
  the next start, and the start-up message says so ([Closing the card](docs/boot.md#closing-the-card)).
