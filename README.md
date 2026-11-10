# qarc

The parts of an **Intel Arc A-series (DG2 / Alchemist)** card that Linux's `xe` driver keeps out of reach.

- `qarc`, a small root-only tool that shows and writes the card's **PL2 power limit**, which `xe` neither shows nor sets on DG2, and logs what is limiting the clock.
- `xe/`, a driver patch that lets `max_freq` go above RP0.

> [!WARNING]
> `qarc pl2` writes a GPU register directly, past what the driver exposes, and can raise the card's power limit above stock. No warranty. Read [Safety](#safety) first.

## Why

On DG2, `xe` exposes one power limit: hwmon `power2_max`, which is PL1. A second limit, PL2, sits in the same register and `xe` hides it on purpose for cards without mailbox power limits (`xe_hwmon_power_is_visible`).

Both limits live in the 64-bit `PACKAGE_RAPL_LIMIT` register at BAR0 `0x1459a0`: PL1 in the low dword, PL2 in the high dword at `0x1459a4`, each laid out like the CPU's `MSR_PKG_POWER_LIMIT`. `xe` reads and writes only the low dword. Writing PL1 from 140 W to 190 W left the high dword unchanged, so PL2 is a separate field. The lock bit (bit 31 of the high dword) is clear.

Measured on an ASRock Arc A580 Challenger (`8086:56a2`, kernel 7.4-rc1, `xe`), 30 s of compute load per row:

| PL1 | PL2 | Average power | Average clock (RP0 2400 MHz) | Throttle reason |
|---|---|---|---|---|
| 150 W (stock) | 150 W (stock) | 149.9 W | 2112 MHz | `pl2` |
| 190 W | 150 W | 149.9 W | 2100–2150 MHz | `pl2` |
| 165 W | 165 W | 149.9 W | 2111 MHz | `pl2` |
| 175 W | 175 W | 149.9 W | 2104 MHz | `pl2` |
| 190 W | 190 W | 149.9 W | 2123 MHz | `pl2` |

**Raising the limits does not raise the cap.** The register keeps whatever is written (it read back 165, 175 and 190 W), but the card stays at 150 W and keeps reporting `pl2` as the reason. So the value the firmware enforces is not simply this register's contents: either the firmware clamps both limits to a built-in maximum equal to stock, or it does not consume the PL2 dword at all. Lowering PL2 under load tells these apart and has not been done yet.

## Use

```console
$ cargo build --release

$ sudo target/release/qarc power          # read-only
PL1      150.0 W  enabled   clamp=1  window 28.000 s
PL2      150.0 W  enabled   clamp=1  window 28.000 s
lock     clear: the register accepts writes
limited  now none  since-cleared pl4+pl2+bit13  (raw 0x29000000)

$ sudo target/release/qarc power 30       # then log watts / MHz / °C / reason for 30 s
$ sudo target/release/qarc pl2 175        # write PL2 (100..=190 W)
$ sudo target/release/qarc pl2 150        # back to stock; a reboot does the same
```

PL1 still applies as the sustained limit, so raise it too:
`echo 175000000 | sudo tee /sys/bus/pci/drivers/xe/*/hwmon/hwmon*/power2_max`.

`scripts/pl2-ladder.sh` does both in steps (165, 175, 190 W) with 30 s of load at each, prints average watts and clock, stops at 85 °C GPU / 90 °C VRAM, and restores the starting limits on exit. With `KEEP_PL1=1` it moves only PL2.

`QARC_PCI=/sys/bus/pci/devices/<addr>` picks a card when there is more than one.

## Safety

- `qarc power` maps the BAR read-only; it cannot write.
- `qarc pl2` changes only the 15-bit value of the PL2 dword and reads it back. It refuses if the register is locked, if PL2 is not enabled, if the card is asleep, if the card is not DG2, or if the value is outside 100–190 W.
- The setting does not survive a reboot.
- A higher PL2 means more heat in the GPU, VRAM and VRM. Watch temperatures; the other limits (PL4, thermal) still apply and are not touched.

## The xe patch

Stock `xe` refuses `max_freq` above `rp0_freq` ("overclocking is not supported", `xe_guc_pc.c`), although GuC defaults to an RPmax above RP0. `xe/oc-max-offset.patch` adds an opt-in module parameter, `oc_max_offset_mhz` (0 = off, capped at 300), that lets `max_freq` reach RP0 + N and logs GuC's RPmax at boot.

Result on the A580: the request is accepted (`max_freq=2700`), but the granted clock never passes RP0 (2400 MHz). The patch is kept here as a record and a starting point, not as a working overclock.

Build for the running kernel: copy `drivers/gpu/drm/xe` from the matching kernel tree, apply the patch, `make -C <tree> M=<copy> modules`, then strip, `sign-file` and `zstd` the module to `xe/xe.ko.zst` (not tracked). Set `K=` in both scripts to that kernel.

- `sudo xe/install.sh` installs it to `updates/` and sets `oc_max_offset_mhz=300`, then reboot.
- `sudo xe/rollback.sh` restores the stock module, then reboot.

## Status

The readings above come from the real card. The PL2 writes in the table were made with an earlier build of this code (same register write); the `qarc` binary itself is covered by tests against a file-backed register map. On the A580 tested, `qarc pl2` above stock gains nothing, so today this is a diagnostic tool, not an overclock.

## License

MIT
