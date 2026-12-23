# FPGA boot and PCIe bring-up

## Who boots what

- The acquisition FPGA is a Zynq XC7Z015 (Rigol calls it "K7"). Its images live in a QSPI flash on the FPGA side, slots at
  0x000000 (factory/default), 0x400000 (the one `start_rigol_app.sh` boots), 0x800000.
- That flash is a Winbond 128 Mbit serial flash. **Verified on the unit** (DHO924S, every cold start logged from
  2026-11-03 to 2026-11-15, under the stock system and under OOS): the Zynq's boot loader reports the flash's JEDEC ID
  EF 40 18 (Winbond, 128 Mbit) on the Zynq's serial console before it loads an image. That ID is shared by more than
  one W25Q128 family; the type W25Q128JV comes from the package marking (`../hardware/datasheets.md`).
- The RK3399 does not see that flash. It talks over **SPI1 (`/dev/spidev1.0`, pins GPIO1_A7/B0/B1/B2)** to a boot monitor
  on the FPGA side, which understands short ASCII commands framed by `\r`.
- After the image is running the FPGA brings up its PCIe endpoint (Xilinx XDMA, 10ee:7022). Only then may the
  RK3399 PCIe host driver probe. That is why `pcie-rockchip` is built as a module.

## `spi2boot <hexaddr>` (what boots the scope)

```
open("/dev/spidev1.0", O_RDWR)
SPI_IOC_WR_BITS_PER_WORD = 8      (ioctl 0x40016b03, then the RD variant)
SPI_IOC_WR_MODE          = 0      (ioctl 0x40016b01)
SPI_IOC_WR_MAX_SPEED_HZ  = 10 MHz (ioctl 0x40046b04)
write(fd, "\rBOOT\r", 6)
write(fd, addr as 4 bytes big endian, 4)        e.g. 00 40 00 00 for 0x400000
wait 3 to 10 s                                  (fixed wait for the image to boot; OOS 3 s, Rigol 10 s)
```

No reply is read. Success is only visible afterwards: the PCIe link trains and register 0x4000 reads the FPGA version
(0xe2072115 for the stock image).

The other monitor command is `\rPROG\r` (flash erase/program, `fpga-image.md`). The stock tools `spi2flash`, `spi2erase`,
`spi2fpga` stream bitstreams into the flash. **OOS never sends anything but `BOOT`.**

## Stock bring-up order (`start_rigol_app.sh`, `load_pcie.sh`, `reload_fpga.sh`)

1. `insmod focaltech_ts.ko`, `sleep 10`
2. `spi2boot 0x400000`, `sleep 10`
3. `insmod pcie-rockchip.ko`, `insmod xdma.ko`, `sleep 1.5`, `chmod 666 /dev/xdma0_*`
4. `insmod spi2afe_gpio fg_m2c_gpio afg_gpio dac_gpio beeper_gpio fan_gpio_clt spi2pll_lxm2582_gpio`
5. `spi2pll_lxm2582` (program the ADC sample clock PLL, see `pll.md`)
6. export GPIO 120, `chmod 666` on `/dev/{fg_m2c_gpio,vendor_storage,afg_gpio,dac_gear_change,spi*,pwm-1,i2c*}`
7. start the scope application (which then initialises clocks, ADC, AFE and the acquisition units through the XDMA BAR)

Recovery when PCIe is gone: stop the application, `rmmod xdma pcie_rockchip`, `spi2boot <addr>`, wait, `insmod` both again.

## Historical OOS observation

Verified on the unit with Linux 6.12.115+, from the OOS development initramfs, under the earlier Gen2 host request:
`oos-hw fpga-boot 0x400000` (spidev1.0, mode 0, 8 bit, 10 MHz), 10 s, `insmod pcierockchiphost.ko`: link at first try,
`10ee:7022` endpoint, 5.0 GT/s x2, BAR0 0xfa000000 (64 KiB), BAR1 0xfa010000 (32 KiB), same as stock;
`insmod xdma.ko poll_mode=1`: `/dev/xdma0_{control,bypass,c2h_0,h2c_0,events_*}`; register 0x4000 = **0xe2072115**
(the stock FPGA version), 0x4034 = 0x2020 (stopped), 0x4044/0x4048 = FPGA DNA. Scripted as `oos-fpga-up`, register access as
`oos-hw rd/wr` (`tools/hw/oos-hw.c`).

The historical 5.0 GT/s x2 reading gives the negotiated state. The endpoint's advertised maximum speed and width
were not read in that observation. With the earlier Gen2 training request, initial training set the width at
2.5 GT/s before the Rockchip driver requested its speed retrain.

After 8b/10b line encoding and before PCIe protocol overhead, Gen1 x2 provides a theoretical 500 MB/s per
direction, compared with 1000 MB/s for the historical Gen2 x2 link. Gen1 also provides 1000 MB/s if both
ports support and negotiate four lanes. These are not measured DMA rates. Historical
[ADR 0029](../adr/code/0029-batch-is-the-default-draw-path.md) reports that the draw paths compared the same
at 2.5 and 5 GT/s under its listed acquisition settings; it does not establish a general throughput equivalence.

`oos-fpga-up` and `oos-fpgad` load xdma.ko with `c2h_timeout=1` unless `xdma.params` in the system settings sets
it (`poll_mode`, `interrupt_mode`, `c2h_timeout` and `h2c_timeout` 1 to 10 s, each once). A C2H read the FPGA does
not finish then ends after 1 s with ETIMEDOUT instead of after the driver's 10 s, also when part of the record had
arrived (`kernel/modules/xdma-timeout.patch`: the unchanged driver returns those bytes instead, and the next read waits
a second time); the live loop of oos-ui counts it (`dma timeouts` in `:SYSTem:STATe?`) and stops with a bounded STOPPED poll before
configuring and arming again, with a wait growing from 1 s to 30 s after mandatory-read failures in a row
(`ui/src/board/dho/hw/dmafault.rs`). Verified on the unit (DHO924S, 2026-11-27) with stalls made by hand: each ended
after 1 s, once also after about 1 MB of the record had arrived, where the unchanged driver needed a second timeout.
The extended recovery policy is not yet verified on hardware; see
[acquisition-start.md](acquisition-start.md#recovery-after-a-failed-c2h-read).

### DMA completion: polling, MSI, never INTx

Without `xdma.params` the driver polls for the completion of a transfer (`poll_mode=1`): one A53 core is 5 to 20 %
busy with it while the acquisition runs. The xdma driver's own default is `poll_mode=0`, so a setting that names only
timeouts (`xdma.params = c2h_timeout=10`) already selects interrupts.

MSI completion is opt-in until its unit check on a DHO924S (below) has passed (ADR 0010): `xdma.msi = on` in
`/oos/system.conf` makes a cold start of `oos-fpgad` load xdma with `poll_mode=0 interrupt_mode=1`, as the stock system
does (`interrupt_mode=1` names MSI, so the driver's automatic choice, MSI-X first, never comes into play). A set
`xdma.params` names the completion itself and wins over the switch. The shell's loader by hand (`oos-fpga-up`) does not
read the switch and polls without a setting.

| Completion | Parameters | State |
|---|---|---|
| polling | `poll_mode=1` | the default; also a start by kexec and an endpoint without MSI (below). Verified on the unit (DHO924S) |
| MSI | `poll_mode=0 interrupt_mode=1` (`xdma.msi = on`; `interrupt_mode` unset takes MSI too where the endpoint has no MSI-X) | opt-in. Verified on a DHO804 in a contributor's fork (release v0.2.2): MSI enabled on the endpoint, the interrupt counts rise, polling thread gone, record rates equal to polling within 2 %, one A53 5 to 20 points less busy, a 20-minute soak without a C2H time-out. **Not yet verified on a DHO924S**: the unit check below is pending, so polling stays the default |
| legacy INTx | `poll_mode=0 interrupt_mode=2` | failed on a DHO804 in the same fork: about 230,000 interrupts/s on one core, C2H time-outs; the warm restart after it ended in a kernel panic, a power cycle recovered. Do not use it |
| MSI after kexec | `poll_mode=0` in a kernel started by kexec | failed on a DHO804 in the same fork: every C2H read timed out, nothing acquired: the completion interrupts did not arrive. Suspected, not verified: the interrupt translation tables the GICv3 keeps from the previous kernel across kexec ([update.md](../update.md)) |

So a kernel started by kexec (any `oos.kexec=` word on the command line) loads xdma with `poll_mode=1` whatever
`xdma.params` says: the setting's `poll_mode` and `interrupt_mode` are left out, its timeouts kept, and the override is
said in the log (`oos-fpgad`, `bringup::xdma_params_for_start`; `oos-fpga-up` the same). The install start of an
update does not bring the FPGA up at all ([update.md](../update.md), step 4); the guard holds for a bring-up by hand
in such a start, and for any later kexec start that acquires. Host-tested (`fpgad` and
`tools/tests/test_xdma_kexec_guard.py`); not yet verified on hardware in OOS.

The driver falls back to legacy INTx without a word when the endpoint cannot have what its mode asks for
(`enable_msi_msix` and `msi_msix_capable` in `kernel/modules/xdma/xdma/libxdma.c`): no capability in the
configuration space, MSI switched off for the device (`no_msi`) or for a bus above it (`PCI_BUS_FLAGS_NO_MSI`), or
refused by the architecture. So `oos-fpgad` reads, after the PCIe host found the endpoint and before it loads xdma, the
endpoint's configuration space (`/sys/bus/pci/devices/0000:01:00.0/config`) and the `msi_bus` attribute of the endpoint
and of each PCI bridge above it in sysfs (the kernel's `no_msi` of the endpoint, the `PCI_BUS_FLAGS_NO_MSI` of the bus
behind a bridge: `0` = MSI off). It loads with `poll_mode=1` (the setting's timeouts kept, said in the log) when the
parameters would end in INTx, when the space cannot be read, or when any `msi_bus` reads `0`, is absent or cannot be
read. Only `interrupt_mode=2` named in `xdma.params` still selects INTx (`bringup::xdma_params_for_endpoint`,
`msi_bus_values`, `msi_allowed`, host-tested). The kexec guard comes first; this check never turns polling into
interrupts. When the kernel still refuses MSI at the driver's `pci_enable_msi`, the probe fails and the `/dev/xdma0_*`
nodes do not appear: `oos-fpgad` then unloads xdma and loads it once more with `poll_mode=1` (said in the log;
`bringup::pcie_up`). Not yet verified on hardware.

PCI configuration space of the endpoint (`10ee:7022`), the fields the check and the unit check read (PCI Local Bus
Specification; capability offsets differ between FPGA images, so the list is walked):

| Offset | Field | Bits | Use |
|---|---|---|---|
| 0x06 | Status | bit 4 Capabilities List | 1: the list at 0x34 is valid |
| 0x34 | Capabilities Pointer | bits 7:2 | offset of the first capability (0x40 or above) |
| cap + 0 | Capability ID | 7:0 | 0x05 MSI, 0x11 MSI-X |
| cap + 1 | Next Capability Pointer | 7:2 | 0 ends the list |
| MSI cap + 2 | Message Control | bit 0 MSI Enable | set by the driver once MSI is in use (`lspci -vv`: `MSI: Enable+`) |

Unit check of MSI, before it becomes the default (ADR 0010): with `xdma.msi = on` in `/oos/system.conf`, after a cold
start (power off and on, not a warm restart) the oos-fpgad line in the log says
`insmod xdma.ko poll_mode=0 interrupt_mode=1 c2h_timeout=1`, MSI Enable is set, the xdma lines of `/proc/interrupts`
count up while the acquisition runs and stand still when it stops, no `cmpl_status_th` polling thread shows in `top -H`, the
record rates match polling, and a warm restart (kexec) still loads with `poll_mode=1` and acquires.

## Matched PCIe cold boots

**Verified on the unit** (the maintainer's DHO924S, 2026-12-02). The maintainer cold-started both installed images
with the power key on the same instrument. The Gen1 candidate was main `1ca8cee8c` with #777 and the device-tree
change of `561b4165`. The Gen2 control was main `1ca8cee8c` with #777 and the previous device-tree speed request.
The candidate requests Gen1 and configures four root-port lanes in the device tree. Link Capabilities gives each
port's advertised speed and width. Link Status gives the speed and width negotiated on the wire.
[Public bench report](https://github.com/dekajoule/oos/pull/793#issuecomment-7353694254).

| Image | Root port advertised | Endpoint advertised | Root port negotiated | Endpoint negotiated |
|---|---|---|---|---|
| Gen2 control | Unreported | Unreported | 5.0 GT/s x2 | 5.0 GT/s x2 |
| Gen1 candidate | 2.5 GT/s x4 | 5.0 GT/s x2 | 2.5 GT/s x2 | 2.5 GT/s x2 |
| Earlier Gen2 build (main of 2026-12-01) | 5.0 GT/s x4 | 5.0 GT/s x2 | 5.0 GT/s x2 | 5.0 GT/s x2 |

The candidate log showed one training line. The link was also at 2.5 GT/s after a mains-off restart. The generic
PCI link recovery path can lift a 2.5 GT/s target if a qualifying downstream port advertises a higher speed.
Whether that path can request a higher speed on this board is not yet verified on hardware.

Acquisition advanced on the candidate with zero DMA timeouts. With a generator on CH1, `tools/device-bench.py`
ran 22 views once per image. Both images displayed about 32.5 pictures/s in all views. The used-records counter
counts records shown. The benchmark tracks acquired records with a separate counter.

| Single-channel time/div | Gen2 control, used records/s | Gen1 candidate, used records/s |
|---|---:|---:|
| 5 ns | 16,744 | 16,121 |
| 50 ns | 15,218 | 14,538 |
| 200 ns | 22,019 | 20,946 |
| 1 µs | 6,678 | 6,311 |

Four-channel and slow views were within 2% in used records/s except `4ch-100us-peak-1k`, which measured 223
on the control and 169 on the candidate. The earlier Gen2 build measured 442 in that view. With one run per
image, the repeatability of the peak-mode difference is unknown. The report leaves useful DMA bytes/s open.

## A BOOT sent too early is lost

After a true power-on the Zynq runs its factory image (slot 0x000000) first, and only that image's boot monitor hears the
BOOT command. The command is not queued: one sent before the monitor listens is lost, the factory image stays, and the
main image never loads.

- **Verified on the unit** (serial consoles of the RK3399 and the Zynq; each of the seven cold starts on 2026-11-08 lost
  its first BOOT, the first two logged in detail): the factory image
  needs about 11.2 s from the FSBL banner to its hand-over (11.2 s in the boots of both days that were logged). In the first
  two starts OOS sent BOOT at about 8.4 s after power-on; in the second one it went out roughly 1.8 s before the
  hand-over. The Zynq console never printed `Recv Command Boot!!!` and never ran the second FSBL pass (`Multiboot Register:
  0x0000C080`) that loads the main image. PCIe then came up on the factory image's endpoint (the same 10ee:7022) and
  register 0x4000 read `0xe1060816` instead of 0xe2072115, so the cold boot stopped at "FPGA image" with nothing
  written. Starts where BOOT arrived after the hand-over (0.03 s and 7.3 s after it) loaded the main image.
- **Assumed:** that `0xe1060816` is the version of the factory image (it is what 0x4000 reads when no BOOT was heard).
- **OOS repeats BOOT** when the version register shows another value after the PCIe bring-up
  (`hal::dho::boot::io::up_with_boot_retries`, `oos-fpgad cold-boot --power-on`): it unloads xdma and the PCIe host
  driver (the BAR is unmapped first, and BOOT is not sent while a module stays loaded: reconfiguring the FPGA behind a
  bound endpoint can lock the CPU up), sends BOOT again, waits as after the first one, loads the drivers and checks
  again. At most twice, because a factory image that loads more slowly than this unit's would swallow the first repeat as
  well; then the cold boot reports the version it reads, as before. While a repeat runs, the start-up screen shows it
  on the running line "FPGA image"; when the image then runs, the line ends as passed with the note "BOOT answered on
  repeat 1 of 2" (or 2 of 2), and when no repeat is answered, the version check fails it. `/tmp/oos-cold.log` keeps every repeat. The
  start that works the first time is unchanged.
- **Verified on the unit** (four cold starts with the fixed code, 2026-11-08, each the same): the first BOOT was lost
  again; at 0x4000 = 0xe1060816 OOS unloaded both modules, sent BOOT again, the Zynq console printed `Recv Command
  Boot!!!` 3.6 s (3.57 to 3.61 s) after the factory image's hand-over and ran the second FSBL pass, PCIe came up a
  second time with 0x4000 = 0xe2072115, and the start-up finished, about 4 s later than a start where the first BOOT
  is heard. **Also verified on the unit:** a warm restart (`reboot` from the shell, the Zynq keeps running): the Zynq
  console printed `Recv Command Boot!!!` at once, the version read 0xe2072115 at the first try, no repeat, and the
  start-up finished as before (all stages ok 7.9 s after the kernel clock started). **Not yet exercised on hardware:**
  the second repeat, and a cold start in which the first BOOT is heard (the host tests cover both). A first version of
  this code left the BAR1 mapping behind after the unload, which kept `rmmod xdma` from working; `Bar1` now unmaps
  when dropped.

## OOS plan for this step (`oos-fpgad` start-up)

1. open `/dev/spidev1.0`, send `\rBOOT\r` + 00 40 00 00 (slot from a config file, default 0x400000)
2. poll instead of sleeping: `modprobe pcie_rockchip_host`; if no link, `rmmod` and retry every 500 ms up to 15 s
   (the RK3399 host driver cannot retrain after one failed attempt without a reload)
3. `modprobe xdma poll_mode=1`, check BAR1 0x4000 == expected version, else fall back to slot 0x000000 once
4. never touch the flash commands
