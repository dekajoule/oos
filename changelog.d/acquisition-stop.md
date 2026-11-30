Fixed:

- STOP invalidates retained ring slots on every disarm, keeps pending acquisition edits until RUN and services DVM
  and level requests before stopped-view rereads. RAW export and full-record measurements keep the accepted capture
  after far zoom. RUN publishes its acquisition identity before release and rejects older queued records. Unconfirmed
  STOPs and delayed completed-SINGLE takeover are reported.
