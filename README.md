# legion-center

Power and thermal control for Lenovo Legion laptops on Linux, built on
in-tree kernel interfaces only.

On Windows, Lenovo's own software applies a laptop's power limits whenever you
switch performance modes. On Linux nothing does, so the machine keeps whatever
the firmware wrote at boot — which on Gen 10 Legions is far below what the
hardware is built for. This project is the missing piece.

## Status

Early. Everything here **reads**; nothing writes yet.

Working today:

- `legionc report` — the full picture: which RAPL zone actually constrains the
  package, what the vendor's own knobs allow, where the thermal trip is, and
  whether firmware locked the MSR limits.
- `legionc watch` — live package power, average frequency, temperature, fan
  speed, and the reason the silicon itself gives for limiting.

Planned: a daemon that applies and re-applies limits across resume and profile
changes, fan curves, GPU power, battery thresholds, and a desktop UI.

## Why not an out-of-tree kernel module

Kernels 6.17 and newer ship `lenovo-wmi-other`, `lenovo-wmi-gamezone` and
`lenovo-wmi-capdata`, which expose the vendor's power, thermal and fan
interfaces through the standard `firmware-attributes` class. Everything this
project needs is already there. Avoiding a DKMS module means nothing breaks
when the kernel updates — the usual failure mode of tools in this space.

## Build and run

```sh
cargo build --release
./target/release/legionc report          # some fields need root
sudo ./target/release/legionc watch 30   # watts and limit causes need root
```

`watch` needs root for the RAPL energy counter and for `/dev/cpu/*/msr`; load
the `msr` module first if it is not loaded.

## What it reads, and why each one matters

| Source | What it answers |
|---|---|
| `intel-rapl-mmio:N` | the limit that is actually enforced |
| `intel-rapl:N` | the limit the MSR interface reports, often locked and inactive |
| `firmware-attributes` | the vendor's declared knobs and their safe bounds |
| `IA32_CORE_PERF_LIMIT_REASONS` | whether power or heat is holding the CPU back |
| `MSR_TEMPERATURE_TARGET` | where the thermal trip really is |
| `MSR_PKG_POWER_LIMIT` bit 63 | whether firmware locked the MSR limits |
| hwmon `coretemp`, `lenovo_wmi_other` | package temperature and fan speed |

Reading both RAPL families is the point. A machine can report a 140 W limit on
the disabled MSR zone while an enabled MMIO zone holds it at 30 W, and only the
`enabled` flag tells them apart.

## Safety

Writes, once they exist, will be clamped to the range the firmware itself
declares in `min_value`/`max_value`. The thermal trip point and PROCHOT are
never touched. Settings copied from a different model are the fastest way to
cook hardware, so model profiles are keyed on the DMI machine type.

## Tested on

Legion Pro 5 16IRX10 (83NN), i9-14900HX + RTX 5070 Laptop, BIOS S9CN13WW,
kernel 7.3, CachyOS.

Reports from other models are welcome — `legionc report` output is exactly what
a model profile is built from.

## License

GPL-3.0-or-later.

## Making limits stick

Firmware rewrites its own values at boot and across suspend, so they have to be
applied again each time. `packaging/` has two systemd units and a config file
for that.

```sh
sudo install -Dm755 target/release/legionc /usr/bin/legionc
sudo install -Dm644 packaging/legion-power.conf /etc/legion-power.conf
sudo install -Dm644 packaging/legion-power.service \
                    packaging/legion-power-resume.service /etc/systemd/system/
sudoedit /etc/legion-power.conf          # put your own values in
sudo systemctl daemon-reload
sudo systemctl enable --now legion-power.service legion-power-resume.service
```

Find your values before enabling anything:

```sh
legionc bounds                                 # what the firmware allows
sudo legionc test --pl1 90 --pl2 120 -s 120    # try, measure, restore
```

A setting is right when a long test stays *power* limited with room left below
the thermal trip. If the verdict mentions temperature, come down.

Measured on the reference machine (Legion Pro 5 16IRX10, i9-14900HX), worst
case AVX2 load on all 32 threads:

| PL1 / PL2 | sustained | clock | hottest | verdict |
|---|---|---|---|---|
| 45 / 30 (firmware default) | 30 W | 1450 MHz | 55 C | power limited, 42 C unused |
| 70 / 100 | 70 W | 2870 MHz | 86 C | power limited |
| **90 / 120** | **90 W** | **3100 MHz** | **74 C** | **power limited, 15 C spare** |
| 110 / 150 | — | — | 97 C in 4 s | thermal, aborted |
| 135 / 195 | — | — | 97 C in 4 s | thermal, aborted |

Real workloads draw less than this load does, so they run cooler than the table.
