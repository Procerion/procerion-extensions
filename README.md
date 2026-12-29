# Procerion extensions

Extensions for the [Procerion Runtime](https://github.com/Procerion/procerion):
services the runtime starts beside the PLC program, each with a setup tool that
Procerion Logic Studio opens for a project.

| Extension | Package | What it does |
|---|---|---|
| OCPP | `org.procerion.ocpp` | An OCPP 1.6J central system on the PLC: EV chargers connect over WebSocket, the program sees their state and meter values and sets their current limit |
| Apple Home | `org.procerion.homekit` | A HomeKit bridge (HAP over IP): switches, lights, sensors, thermostats and blinds of the PLC program in the Home app |
| Home Assistant | `org.procerion.homeassistant` | MQTT discovery: the program's variables as Home Assistant entities, commands written back through the runtime |
| OpenECraft | `org.procerion.openecraft` | Reads the PLC stations, I/O cards and channels of an OpenECraft project for Logic Studio's import of an electrical design (runs on the PC, needs OpenECraft there) |
| Power analysis | `org.procerion.power` | An analysis for the scope of Logic Studio: phasors, symmetrical components, unbalance, power and harmonics of three voltages and currents (runs on the PC) |
| Control analysis | `org.procerion.control` | An analysis for the scope of Logic Studio: step responses, one tuning beside another, oscillation and how well a loop keeps its setpoint (runs on the PC) |
| Ventilation analysis | `org.procerion.hvac` | An analysis for the scope of Logic Studio: moist air in the T-x or Mollier diagram, and heat recovery, SFP, air balance and filters of an air handling unit (runs on the PC) |
| Measuring instruments | `org.procerion.instruments` | Measurements as channels in the scope of Logic Studio, beside the PLC's variables: SCPI over the network, a serial port, USB or GPIB (with VISA), Modbus meters, and a simulated instrument (runs on the PC) |

A service only reads and writes the variables its setup names, through the
runtime's control port with a login of its own; the symbol configuration of the
project limits it further. Secrets (passwords) are stored on the PLC, never in
the project.

## Layout

```text
extensions/<name>/        the service (Rust, runs on the PLC)
extensions/<name>-setup/  its setup tool (Rust, egui, runs on the PC Studio is on)
packages/org.procerion.*/ the package Studio installs: package.toml, help, built files in bin/
scripts/build-*.ps1       build a package for this computer and, with Zig, for the WAGO PFC200
```

The services build against the plugin API client (`plc-runtime-client`) and the
translation catalogues (`procerion-i18n`) of the main repository, as Git
dependencies at one of its release tags.

## Building

```sh
cargo test --locked --workspace
pwsh scripts/build-ocpp-extension.ps1 -NoArm
```

`-NoArm` builds for this computer only; without it the script also
cross-compiles the service for the PFC200 (it installs Zig and cargo-zigbuild).
Studio's installer brings the built packages; to use your own build, put the
package folder in your packages folder (Studio: Extensions → My packages folder).

To write an extension of your own, see
[Writing an extension](https://github.com/Procerion/procerion/blob/main/docs/WRITING-AN-EXTENSION.md).

## Licence

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at
your option, as Logic Studio and the runtime; see [LICENSING.md](LICENSING.md).
Contributions are welcome under the same licences ([CONTRIBUTING.md](CONTRIBUTING.md)).

Apple, HomeKit and Home are trademarks of Apple Inc.; Home Assistant is a
trademark of the Open Home Foundation; OpenECraft is a project of its own; OCPP is a standard of the Open Charge
Alliance. The extensions are not affiliated with or endorsed by them, and the
HomeKit bridge is not MFi certified (the Home app says so when it is added).
