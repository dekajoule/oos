Fixed:

- Start-up: when the FPGA image needs a repeated BOOT command and then runs, the start-up screen shows the step as
  passed with the note "BOOT answered on repeat 1 of 2", no longer the warning "the BOOT command got no answer"; a
  start whose repeats get no answer still fails at "FPGA image" ([Troubleshooting](wiki/Troubleshooting.md)).
