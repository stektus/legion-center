# legion-center

Power and thermal control for Lenovo Legion laptops on Linux, built on
in-tree kernel interfaces only.

On Windows, Lenovo's own software applies a laptop's power limits whenever you
switch performance modes. On Linux nothing does, so the machine keeps whatever
the firmware wrote at boot — which on Gen 10 Legions is far below what the
hardware is built for. This project is the missing piece.

## Status

Early, but useful today.

Working:

- `legionc report` — the full picture: which RAPL zone actually constrains the
  package, what the vendor's own knobs allow, where the thermal trip is, and
  whether firmware locked the MSR limits.
- `legionc watch` — live package power, average frequency, temperature, fan
  speed, and the reason the silicon itself gives for limiting.
- `legionc test` — apply a limit, load the CPU, measure, and always restore.
- `legiond` — applies per-mode limits and follows the Fn+Q mode switch.
- Fans: auto, maximum, or a temperature curve held by `legiond`.
- GPU telemetry, without waking a sleeping GPU.

Planned: battery thresholds and a desktop UI in the
spirit of Lenovo's own — clear, and showing the measured value next to every
configured one.

## Why not an out-of-tree kernel module

Kernels 6.17 and newer ship `lenovo-wmi-other`, `lenovo-wmi-gamezone` and
`lenovo-wmi-capdata`, which expose the vendor's power, thermal and fan
interfaces through the standard `firmware-attributes` class. Everything this
project needs is already there. Avoiding a DKMS module means nothing breaks
when the kernel updates — the usual failure mode of tools in this space.

## Build and try

```sh
cargo build --release
./target/release/legionc report                 # some fields need root
./target/release/legionc bounds                 # what the firmware allows
sudo ./target/release/legionc watch 30          # live watts and limit causes
sudo ./target/release/legionc test --pl1 90 --pl2 120 -s 60
```

`test` applies the limits, loads every CPU thread, prints what the machine
actually did, and then puts the previous values back — even if it fails
halfway. It is the safe way to find out what your machine can take.

Measuring needs root for the RAPL energy counter and for `/dev/cpu/*/msr`;
load the `msr` module first if it is not loaded.

## Following the mode switch

The hotkey that changes the performance mode — **Fn+Q** on a Legion — moves the
platform profile, but on Linux nothing applies the power limits that belong to
that mode. `legiond` does: it applies the limits for the current mode, then
waits on the profile file. The kernel wakes it the instant the mode changes, so
the new limits take effect immediately, without polling.

It also re-checks every minute and puts the values back if firmware reset them,
which it does at boot and across suspend.

Limits live in one line per mode:

```text
# mode      = PL1 PL2   (watts, sustained then burst)
low-power   = 50 60
balanced    = 70 100
performance = 90 120
max-power   = 90 120
```

A mode with no line is left exactly as firmware set it, so a half-filled file
is harmless. Values outside what the machine declares are clamped, and the
daemon says so in the journal instead of quietly writing something else.

### Install

```sh
cargo build --release
sudo install -Dm755 target/release/legionc target/release/legiond -t /usr/bin/
sudo install -Dm644 packaging/legion-center.conf /etc/legion-center.conf
sudo install -Dm644 packaging/legiond.service /etc/systemd/system/legiond.service
sudoedit /etc/legion-center.conf      # your own values, see below
sudo systemctl daemon-reload
sudo systemctl enable --now legiond.service
journalctl -u legiond -f              # press Fn+Q and watch it follow
```

### Finding your values

The shipped file is measured on one machine. Measure yours before enabling:

```sh
legionc bounds                                 # what the firmware allows
sudo legionc test --pl1 90 --pl2 120 -s 120    # try, measure, restore
```

A value is right when a long test stays *power* limited with room below the
thermal trip. If the verdict mentions temperature, come down.

Measured on the reference machine (Legion Pro 5 16IRX10, i9-14900HX), worst
case AVX2 load on all 32 threads:

| PL1 / PL2 | sustained | clock | hottest | verdict |
|---|---|---|---|---|
| 45 / 30 (firmware default) | 30 W | 1450 MHz | 55 C | power limited, 42 C unused |
| 70 / 100 | 70 W | 2870 MHz | 86 C | power limited |
| **90 / 120** | **90 W** | **3100 MHz** | **74 C** | **power limited, 15 C spare** |
| 110 / 150 | — | — | 97 C in 4 s | thermal, aborted |
| 135 / 195 | — | — | 97 C in 4 s | thermal, aborted |

Real workloads draw less than this load, so they run cooler than the table.

## Fans

```sh
legionc fan                       # speed, and whether firmware or a fixed target is in charge
sudo legionc fan max              # flat out, until `legionc fan auto`
sudo legionc fan auto             # hand them back to the firmware
sudo legionc fan test 3000 -s 30  # a fixed speed for a while, under a temperature guard
```

**A fan target on this hardware is a fixed speed, not a floor.** Measured: with
both fans at 2500 rpm and the CPU at 120 W, the package climbed from 78 to 93 C
in 40 seconds and the fans never moved. The firmware does not step in. Whatever
sets a fixed speed has taken over cooling, so the rules below are not options:

- A curve is accepted only if it reaches full speed by 85 C.
- At 90 C on the instantaneous reading, every fan goes to maximum, whatever
  the curve says. An unreadable temperature also means maximum.
- The curve itself follows a smoothed temperature (about 8 s), so a compile's
  sub-second spike does not make the fans howl.
- When `legiond` stops it returns the fans to firmware auto; if it is killed
  outright, the unit's `ExecStopPost` does the same. Both paths are tested.
- `legionc fan test` always ends in auto and stops early at 90 C. The CLI never
  leaves a fixed speed behind; only the daemon holds one.

In `/etc/legion-center.conf`:

```text
fan = curve                                      # or auto (default) or max
curve = 50:1700 60:2300 70:3100 78:4200 85:5300  # temperature:rpm
```

The hotter of the CPU package and the GPU (when it is awake) drives the curve.

## GPU

`legionc report` and `legionc watch` show the discrete NVIDIA GPU's power,
enforced limit, temperature, clock and throttle reasons. They ask `nvidia-smi`
only when the PCI runtime status says the GPU is already awake, so looking
never wakes it.

The GPU's power ceiling is not settable from here. The driver reports
`Requested Power Limit: N/A`, and the firmware's GPU knobs move only in the
custom profile, which on the reference machine costs the GPU 20 W. `report`
does flag one known fault: an enforced limit under half the ceiling, which is
how the Gen 10 "GPU stuck low" problem shows up.

## What it reads, and why each one matters

| Source | What it answers |
|---|---|
| `intel-rapl-mmio:N` | the limit that is actually enforced |
| `intel-rapl:N` | the limit the MSR interface reports, often locked and inactive |
| `firmware-attributes` | the vendor's declared knobs and their safe bounds |
| Intel DTT `power_limits` | what the platform accepts |
| `IA32_CORE_PERF_LIMIT_REASONS` | whether power or heat is holding the CPU back |
| `MSR_TEMPERATURE_TARGET` | where the thermal trip really is |
| `MSR_PKG_POWER_LIMIT` bit 63 | whether firmware locked the MSR limits |
| hwmon `coretemp`, `lenovo_wmi_other` | package temperature, fan speed and fan targets |
| `nvidia-smi`, PCI runtime status | GPU state, read only when already awake |
| `platform_profile` | the current mode, and a wake-up when it changes |

Reading both RAPL families is the point. A machine can report a 140 W limit on
the disabled MSR zone while an enabled MMIO zone holds it at 30 W, and only the
`enabled` flag tells them apart.

## Safety

- Writes are clamped to the range the machine itself declares, taking the
  stricter of the Lenovo WMI attributes and Intel DTT. Nothing in this source
  tree carries a power number for your hardware.
- A source that reports `min == max` is treated as fixed, not as a floor —
  otherwise a safety check would clamp every request *up*.
- Every write is read back, and a mismatch is reported, not hidden.
- PL2 is never left below PL1.
- The thermal trip point and PROCHOT are never touched.
- Writing refuses to run on battery unless asked to.

## Tested on

Legion Pro 5 16IRX10 (83NN), i9-14900HX + RTX 5070 Laptop, BIOS S9CN13WW,
kernel 7.3, CachyOS.

Reports from other models are welcome — `legionc report` and `legionc bounds`
output is exactly what a model profile is built from.

## Authors

- stektus — idea, hardware, testing on the reference machine
- Claude (Anthropic) — design and implementation, working with stektus

## Not affiliated with Lenovo

This is an independent project. It is not made, endorsed or supported by
Lenovo. "Lenovo", "Legion", "Legion Space" and "Vantage" are trademarks of
Lenovo, used here only to say which hardware this works with.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
