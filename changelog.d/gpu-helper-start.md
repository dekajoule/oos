Fixed:

- System > Graphics = GPU: the screen and remote commands no longer stop while the GPU helper starts. The CPU draws
  until the helper answers, and a helper that does not answer within 10 s is ended and the CPU keeps drawing.
