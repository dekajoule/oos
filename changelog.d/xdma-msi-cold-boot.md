Added:

- Acquisition: `xdma.msi = on` in the system settings makes a cold start load the DMA driver with MSI completion
  instead of polling, as the stock system does, so one A53 core is no longer busy polling while the acquisition runs.
  Off by default until it is verified on a DHO924S; a start after an installed update, and an FPGA endpoint the kernel
  gives no MSI, keep polling ([FPGA boot](docs/protocols/fpga-boot.md#dma-completion-polling-msi-never-intx)).
