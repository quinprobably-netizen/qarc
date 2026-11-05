# arc-fan

Fan control for **Intel Arc A-series (DG2 / Alchemist)** graphics cards on Linux: a fixed speed or a temperature curve, plus a small daemon that keeps the setting applied.

Linux's `xe` and `i915` drivers only *report* these cards' fan speed (`fan1_input`). The card's firmware does accept a user fan curve through the GPU's PCODE mailbox. arc-fan writes that curve directly over PCI BAR0.

```console
$ arc-fan status
0000:03:00.0  8086:56a2 (subsystem 1849:6003)  driver xe
  pkg 53°C  vram 62°C
  fan 1667 rpm
  applied 50°:30% 60°:40% 70°:55% 80°:75% 88°:100% 89°:100% (12 s ago)

$ sudo arc-fan set 60                     # fixed 60 %
$ sudo arc-fan curve 50:30,70:55,88:100   # firmware follows GPU temperature
$ sudo arc-fan auto                       # back to the card's stock curve
```

> [!WARNING]
> This writes undocumented firmware commands to your GPU, bypassing the kernel driver's mailbox lock. It has worked without problems in testing, but it comes with no warranty. Read [Safety](#safety) first.

## Supported cards

DG2 cards: A310, A380, A580, A750, A770 (PCI device IDs `0x5690`–`0x56c2`, `0x4f80`–`0x4f88`), on the `xe` or `i915` driver.

| Card | Firmware | Kernel | Result |
|---|---|---|---|
| ASRock Arc A580 Challenger (`8086:56a2`, `1849:6003`) | DG02_1.3270 | 7.4-rc1, `xe` | works: 50 % ≈ 1900 rpm, 80 % ≈ 2500, 100 % ≈ 3280 |
| Sparkle Arc A770 Titan OC, ASRock A770 Phantom Gaming | — | `xe` | works, reported by [intel-arc-a770-fan-control](https://github.com/AIVirtuoso/intel-arc-a770-fan-control) |

Battlemage (B-series) cards use a different protocol, and arc-fan refuses to touch them. Intel is adding Battlemage fan control to the kernel's `xe` driver itself.

Please open an issue with `arc-fan list` / `arc-fan check` output for other cards.

## Install

Needs Rust (1.88+) and root.

```sh
git clone https://github.com/quinprobably-netizen/arc-fan && cd arc-fan
./install.sh        # builds, installs /usr/local/bin/arc-fan, /etc/arc-fan.conf and arc-fan.service
```

The card loses the setting on suspend-to-RAM and reboot. The service therefore applies `/etc/arc-fan.conf` at boot and re-applies it every 30 s. Edit the file, and the change applies within 30 s. Stopping the service (or it crashing) restores the stock curve.

```ini
# /etc/arc-fan.conf
curve = 50:30, 60:40, 70:55, 80:75, 88:100
# fixed = 45
# stock = true
# device = 0000:03:00.0   # only with several cards
```

`./install.sh --uninstall` removes it again.

## Commands

| Command | |
|---|---|
| `arc-fan status` | card, temperatures, fan RPM, last applied setting (no root) |
| `arc-fan list` | Arc A-series cards found (no root) |
| `arc-fan set PCT` | fixed speed |
| `arc-fan curve T:P,...` | up to 9 points (°C:percent), interpolated by the firmware on GPU package temperature |
| `arc-fan auto` | stock firmware curve |
| `arc-fan daemon [--config FILE]` | what the service runs |
| `arc-fan check` | read-only diagnostics: MMIO, PCODE mailbox, tach |

`--device ADDR` picks a card. `--unsafe` lifts the safety rules below.

## Safety

- **Curves must reach 100 % by 95 °C.** A fixed speed still ramps to 100 % between 85 and 95 °C. These rules hold inside the card's firmware, so they protect the card even if arc-fan stops running. The firmware itself enforces no minimum speed: a flat 30 % table stays at 30 % under full load. `--unsafe` / `unsafe = true` disables these rules.
- **Low speeds hunt.** Below roughly 35–40 % the fans cycle between stopped and ~1400 rpm, as the stock curve does at idle.
- **Busy mailbox:** the mailbox is shared with the kernel driver. arc-fan checks the READY bit before every transaction and retries while it is busy. A collision then fails cleanly instead of interleaving, but the race cannot be ruled out entirely.
- **Runtime power management:** the card is held awake (`power/control = on`) only while a command is sent.
- **One controller at a time:** [omarchy-fans](https://github.com/quinprobably-netizen/omarchy-fans) drives the same table. `arc-fan.service` conflicts with its daemon, `arc-fan daemon` refuses to start while that daemon runs, and `set`/`curve`/`auto` warn that it will overwrite them.
- **Nothing reads back:** the firmware returns 0 for every fan-table read. `status` shows what arc-fan last sent, not what the card holds.

## How it works

PCODE mailbox registers in BAR0 (the same ones the kernel uses, see `drivers/gpu/drm/xe/xe_pcode.c`):

| Register | Offset |
|---|---|
| `PCODE_MAILBOX` | `0x138124`: bit 31 READY, param2 in 23:16, param1 in 15:8, command in 7:0. The status comes back in 7:0 |
| `PCODE_DATA0` / `DATA1` | `0x138128` / `0x13812C` |

DG2 fan table, command `FAN_SPEED_CONTROL = 0x7D`, param2 = 0:

1. subcommand `0x1`, DATA0 = number of points (1–10; **0 restores the stock curve**). It has to come first.
2. subcommand `0x2` once per pair of points: DATA0 = `pt[i] | pt[i+1] << 16`, with `pt = temp_°C | speed_% << 8`.

The firmware interpolates on the package temperature (hwmon `temp2`) and holds the last point's speed above it. arc-fan appends a sentinel one degree above the last point, as the reference tool does. On DG2, every `0x7D` read (stock table, point count, min PWM) returns 0. Commands DG2 doesn't know return success with no data, so a missing feature fails silently. Only the fan's response confirms a write.

`src/pcode.rs` has the mailbox and the table encoding. `tests/emulated.rs` runs it against a file-backed fake BAR.

## Credits

The DG2 fan-table protocol was reverse-engineered by [AIVirtuoso/intel-arc-a770-fan-control](https://github.com/AIVirtuoso/intel-arc-a770-fan-control) (MIT). arc-fan is an independent Rust implementation, verified on an A580. The mailbox handshake follows the Linux `xe` driver.

## License

MIT
