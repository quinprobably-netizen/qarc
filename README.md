# qarc

The parts of an **Intel Arc A-series (DG2 / Alchemist)** card that Linux's `xe` driver keeps out of reach.

- `qarc power` / `qarc pl2`, a small root-only tool that shows and writes the card's **PL2 power limit**, which `xe` neither shows nor sets on DG2, and logs what is limiting the clock.
- `qarc fan`, a fixed speed or a temperature curve, plus a small daemon that keeps the setting applied. `xe` and `i915` only *report* these cards' fan speed (`fan1_input`). The firmware accepts a user fan curve through the GPU's PCODE mailbox; `qarc fan` writes that curve directly over PCI BAR0.
- `xe/`, a driver patch that lets `max_freq` go above RP0.

Formerly the separate [arc-fan](https://github.com/quinprobably-netizen/arc-fan) project. `arc-fan X` is now `qarc fan X`. The service is `qarc-fan.service` (was `arc-fan.service`).

> [!WARNING]
> `qarc pl2` writes a GPU register directly, past what the driver exposes, and can raise the card's power limit above stock. `qarc fan` writes undocumented firmware commands, bypassing the kernel driver's mailbox lock. It has worked without problems in testing. No warranty. Read [Safety](#safety) first.

## Why PL2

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

## Power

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

`scripts/pl2-ladder.sh` does both in steps (165, 175, 190 W) with 30 s of load at each, prints average watts and clock, stops at 85 °C GPU / 90 °C VRAM, and restores the starting limits on exit. It does not start if PL2 begins outside 100–190 W, which `qarc pl2` could not write back. With `KEEP_PL1=1` it moves only PL2.

`QARC_PCI=/sys/bus/pci/devices/<addr>` picks a card when there is more than one; without it `power` and `pl2` then refuse. Fan commands use `--device` instead (below).

## Supported cards

DG2 cards: A310, A380, A580, A750, A770 (PCI device IDs `0x5690`–`0x56c2`, `0x4f80`–`0x4f88`), on the `xe` or `i915` driver. The same set is accepted for PL2 and for the fan.

| Card | Firmware | Kernel | Result |
|---|---|---|---|
| ASRock Arc A580 Challenger (`8086:56a2`, `1849:6003`) | DG02_1.3270 | 7.4-rc1, `xe` | fan works: 50 % ≈ 1900 rpm, 80 % ≈ 2500, 100 % ≈ 3280. PL2 reads and writes; raising it does not raise the 150 W cap |
| Sparkle Arc A770 Titan OC, ASRock A770 Phantom Gaming | — | `xe` | fan works, reported by [intel-arc-a770-fan-control](https://github.com/AIVirtuoso/intel-arc-a770-fan-control) |

Battlemage (B-series) cards use a different fan protocol, and qarc refuses to touch them. Intel is adding Battlemage fan control to the kernel's `xe` driver itself.

Please open an issue with `qarc fan list` / `qarc fan check` output for other cards.

## Install

Needs Rust (1.88+) and root.

```sh
git clone https://github.com/quinprobably-netizen/qarc && cd qarc
./install.sh        # builds, installs /usr/local/bin/qarc, the fan config and qarc-fan.service
```

The card loses a fan setting on suspend-to-RAM and reboot. The service therefore applies the fan config at boot and re-applies it every 30 s. Edit the file, and the change applies within 30 s. Stopping the service (or it crashing) restores the stock curve.

The daemon reads `/etc/qarc/fan.conf` when that file exists, and otherwise `/etc/arc-fan.conf`. `install.sh` creates `/etc/qarc/fan.conf` only when neither file is already there, and it disables `arc-fan.service` if that unit is still installed.

```ini
# /etc/qarc/fan.conf
curve = 50:30, 60:40, 70:55, 80:75, 88:100
# fixed = 45
# stock = true
# device = 0000:03:00.0   # only with several cards
```

`./install.sh --uninstall` removes the binary and `qarc-fan.service`. It leaves both config files in place.

The `xe/` patch is separate. See [The xe patch](#the-xe-patch).

## Fan commands

```console
$ qarc fan status
0000:03:00.0  8086:56a2 (subsystem 1849:6003)  driver xe
  pkg 53°C  vram 62°C
  fan 1667 rpm
  applied 50°:30% 60°:40% 70°:55% 80°:75% 88°:100% 89°:100% (12 s ago)

$ sudo qarc fan set 60                     # fixed 60 %
$ sudo qarc fan curve 50:30,70:55,88:100   # firmware follows GPU temperature
$ sudo qarc fan auto                       # back to the card's stock curve
```

| Command | |
|---|---|
| `qarc fan status` | card, temperatures, fan RPM, last applied setting (no root) |
| `qarc fan list` | Arc A-series cards found (no root) |
| `qarc fan set PCT` | fixed speed |
| `qarc fan curve T:P,...` | up to 9 points (°C:percent), interpolated by the firmware on GPU package temperature |
| `qarc fan auto` | stock firmware curve, on every card unless `--device` picks one |
| `qarc fan daemon [--config FILE]` | what the service runs |
| `qarc fan check` | read-only diagnostics: MMIO, PCODE mailbox, tach |

`--device ADDR` picks a card. `--unsafe` lifts the fan safety rules below.

## Safety

### Power

- `qarc power` maps the BAR read-only; it cannot write.
- `qarc pl2` changes only the 15-bit value of the PL2 dword and reads it back. It refuses if the register is locked, if PL2 is not enabled, if the card is asleep, if the card is not DG2, if the value does not fit the units the card reports, or if the value is outside 100–190 W.
- The setting does not survive a reboot.
- A higher PL2 means more heat in the GPU, VRAM and VRM. Watch temperatures; the other limits (PL4, thermal) still apply and are not touched.

### Fans

- **Curves must reach 100 % by 95 °C.** A fixed speed still ramps to 100 % between 85 and 95 °C. These rules hold inside the card's firmware, so they protect the card even if qarc stops running. The firmware itself enforces no minimum speed: a flat 30 % table stays at 30 % under full load. `--unsafe` / `unsafe = true` disables these rules.
- **Low speeds hunt.** Below roughly 35–40 % the fans cycle between stopped and ~1400 rpm, as the stock curve does at idle.
- **Busy mailbox:** the mailbox is shared with the kernel driver. qarc checks the READY bit before every transaction and retries while it is busy. A collision then fails cleanly instead of interleaving, but the race cannot be ruled out entirely.
- **Half-sent curves:** if the card refuses part of a curve, qarc puts the stock curve back.
- **Runtime power management:** the card is held awake (`power/control = on`) only while a command is sent.
- **One controller at a time:** [omarchy-fans](https://github.com/quinprobably-netizen/omarchy-fans) drives the same table. `qarc-fan.service` conflicts with its daemon, `qarc fan daemon` refuses to start while that daemon runs, and `set`/`curve`/`auto` warn that it will overwrite them.
- **Nothing reads back:** the firmware returns 0 for every fan-table read. `status` shows what qarc last sent, not what the card holds. After a reboot the note moves from `/run/arc-fan/applied` to `/run/qarc-fan/applied`; `status` still reads the old file if the new one is absent.

## How the fan curve is written

PCODE mailbox registers in BAR0 (the same ones the kernel uses, see `drivers/gpu/drm/xe/xe_pcode.c`):

| Register | Offset |
|---|---|
| `PCODE_MAILBOX` | `0x138124`: bit 31 READY, param2 in 23:16, param1 in 15:8, command in 7:0. The status comes back in 7:0 |
| `PCODE_DATA0` / `DATA1` | `0x138128` / `0x13812C` |

DG2 fan table, command `FAN_SPEED_CONTROL = 0x7D`, param2 = 0:

1. subcommand `0x1`, DATA0 = number of points (1–10; **0 restores the stock curve**). It has to come first.
2. subcommand `0x2` once per pair of points: DATA0 = `pt[i] | pt[i+1] << 16`, with `pt = temp_°C | speed_% << 8`.

The firmware interpolates on the package temperature (hwmon `temp2`) and holds the last point's speed above it. qarc appends a sentinel one degree above the last point, as the reference tool does. On DG2, every `0x7D` read (stock table, point count, min PWM) returns 0. Commands DG2 doesn't know return success with no data, so a missing feature fails silently. Only the fan's response confirms a write.

`src/pcode.rs` has the mailbox and the table encoding. `src/mmio.rs` maps the BAR. `tests/emulated.rs` runs the fan path against a file-backed fake BAR.

## The xe patch

Stock `xe` refuses `max_freq` above `rp0_freq` ("overclocking is not supported", `xe_guc_pc.c`), although GuC defaults to an RPmax above RP0. `xe/oc-max-offset.patch` adds an opt-in module parameter, `oc_max_offset_mhz` (0 = off, capped at 300), that lets `max_freq` reach RP0 + N and logs GuC's RPmax at boot.

Result on the A580: the request is accepted (`max_freq=2700`), but the granted clock never passes RP0 (2400 MHz). The patch is kept here as a record and a starting point, not as a working overclock.

Build for the running kernel: copy `drivers/gpu/drm/xe` from the matching kernel tree, apply the patch, `make -C <tree> M=<copy> modules`, then strip, `sign-file` and `zstd` the module to `xe/xe.ko.zst` (not tracked). Set `K=` in both scripts to that kernel.

- `sudo xe/install.sh` installs it to `updates/` and sets `oc_max_offset_mhz=300`, then reboot.
- `sudo xe/rollback.sh` restores the stock module, then reboot.

## Status

The PL2 readings above come from the real card. The PL2 writes in the table were made with an earlier build of this code (same register write); the `qarc` binary itself is covered by tests against a file-backed register map. On the A580 tested, `qarc pl2` above stock gains nothing, so the power half is a diagnostic tool, not an overclock.

The fan table was verified on the same A580: the speeds in the supported-cards table are measured, not estimated.

## Credits

The DG2 fan-table protocol was reverse-engineered by [AIVirtuoso/intel-arc-a770-fan-control](https://github.com/AIVirtuoso/intel-arc-a770-fan-control) (MIT). The fan code, brought over from arc-fan, is an independent Rust implementation. The mailbox handshake follows the Linux `xe` driver.

## License

MIT
