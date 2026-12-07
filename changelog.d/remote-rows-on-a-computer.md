Fixed:

- On a computer (`--serve`, or oos-ui without the scope), **System > Network > Remote services** shows VXI-11 and
  HiSLIP as they are there: HiSLIP on with its port, VXI-11 off. Before, both rows showed their switches, so HiSLIP
  read Off while it listened and VXI-11 On while it was closed; those two switches now leave the setting alone there
  and say why. Nothing changes on a scope ([Remote Control](wiki/Remote-Control.md)).
