Changed:

- Acquisition: a cold start loads the DMA driver with MSI completion instead of polling, as the stock system does;
  one A53 core is no longer busy polling while the acquisition runs. A start after an installed update and an FPGA
  without MSI keep polling, and `xdma.params = poll_mode=1` brings polling back
  ([FPGA boot](docs/protocols/fpga-boot.md#dma-completion-polling-msi-never-intx)).
