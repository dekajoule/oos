Fixed:

- A monitor on HDMI no longer shows its picture blacked out for a moment when the picture's size changes: the black
  bars are drawn into a buffer before it is shown, never into the one on the screen
  ([draw pipeline](docs/draw-pipeline-plan.md)).
- When the display refuses a new picture (its page flip and the mode set after it both fail), the picture before it
  stays on the screen.
- When every screen buffer is still in use (a page flip that completes late), the screen keeps its picture for that
  step instead of drawing into a buffer that is still shown; a monitor whose picture the GPU makes keeps its picture
  too, and a screenshot waits for the next picture that is shown.
