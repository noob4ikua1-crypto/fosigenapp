# Fossibot Desktop (Rust)

A desktop control panel for **Fossibot power stations** (and other stations that use the BrightEMS app) and **MaxPeedingRods generators** (MXR4000GT, MXR4000). It connects directly over Bluetooth, with no cloud and no account. It builds as a single native program for Windows, macOS and Linux.

**Shows:** battery %, extra battery packs, input and output watts (AC, solar/DC, each USB port), time to full and time remaining, AC output voltage and frequency.
**Controls:** AC, DC and USB outputs, the light and its mode (On / SOS / Flashing), AC silent charging, key sound, and the charge and discharge limits.

Supported: FOSSiBOT F2400, F3600, F3600 Pro · AFERIY P210, P310 · SYDPOWER N052, N066 · Eco Play SYD2400, SYD3600.

## Generator tab
**Shows:** running/stopped/protection status, fuel level, output power, voltage and frequency, this run's time, total engine time, faults, serial number (plus engine speed and starter battery when the generator reports them).
**Controls:** start and stop (MXR4000GT; the MXR4000 has no remote start) and ECO mode.

**Remote start is locked by default.** Tick *Allow remote start* on the generator tab to unlock it, and every start still asks for confirmation. A running generator makes carbon monoxide, so only use remote start if it always stands outdoors. *Stop* always works.

### One-time setup: get the generator's key
The generator encrypts its Bluetooth link (Tuya Bluetooth protocol) with a per-device **local key**. The key isn't broadcast, so you need to read it once from Tuya's developer platform:

1. Remove the generator from the MaXpeedingRods app, then add it in the **Smart Life** app (over Bluetooth).
2. Create a free account at <https://platform.tuya.com> and a **Cloud project**. Pick the data centre for your region (e.g. *Central Europe*).
3. In the project, open **Devices → Link App Account** and scan the QR code with Smart Life.
4. Open **Cloud → API Explorer → Device Management → Query Device Details** with the generator's Device ID. The answer contains `local_key`, `uuid` and `id`.
5. In this app, open the **Generator** tab, enter the three values, pick the generator (★) from the list, and click **Connect**.

Notes:
- The local key **changes every time the generator is paired with an app**. If you re-pair it, read the new key and update it under *Setup…*.
- The generator accepts only **one** Bluetooth connection, so close the phone app while this app is connected.
- The key is stored in plain text in the app's config file (see below). Treat that file like a password.

## Alerts tab
Get a notification when the battery or the generator's fuel **drops to** or **rises to** a level you choose. Add as many alerts as you like. New installs start with battery at 20% and fuel at 20%.

- **This computer:** a normal desktop notification.
- **Phone:** a push message through [ntfy](https://ntfy.sh), a free app for Android and iPhone that needs no account. Turn on *Phone*, install the ntfy app, and subscribe to the topic the Alerts tab shows. *Send a test* checks both.

Notes:
- Alerts are sent by this app, so it has to be open and connected to the device. Minimized is fine.
- An alert is sent once, and again only after the level has moved at least 3% back.
- Phone alerts contain the level and the device's name. They pass through the ntfy.sh server, and anyone who knows the topic can read them, so the app creates a random one. You can enter your own ntfy server instead.
- If the push server can't be reached, the app retries for about 20 minutes.

## Build
1. Install Rust from <https://rustup.rs> (on Windows, accept the prompt to install the Visual Studio C++ build tools).
2. Linux only, install the Bluetooth and windowing headers:
   `sudo apt install libdbus-1-dev pkg-config libxkbcommon-dev`
3. Build:
   ```bash
   cargo build --release
   ```
   The program is `target/release/fossibot-desktop` (`fossibot-desktop.exe` on Windows). It's a single file you can copy anywhere. On Windows it opens without a console window.

## Use
1. **Close the BrightEMS app on your phone, or turn off the phone's Bluetooth.** The station accepts only one Bluetooth connection at a time.
2. On the first start, the device screen opens and scans. Click the entry marked ★ (usually named `FOSSIBOT…` or `POWER…`).
3. The app remembers the station and reconnects automatically. Use **Devices…** to switch.
4. To tell similar devices apart, click ✏ next to any device in a scan list (power station or generator) and give it your own name. The name is tied to the device's Bluetooth address (MAC), so it stays put across scans and restarts. Clear the field to go back to the original name.

Options:
- `fossibot-desktop --demo` runs with a simulated station and generator, so you can try the interface without hardware.
- `fossibot-desktop --debug` prints the raw Bluetooth frames in the terminal, which helps if a value looks wrong.

macOS: the first time, allow Bluetooth access for Terminal (or whichever app launches the program).

## Code layout
| File | What it does |
|---|---|
| `src/protocol.rs` | Frame building, CRC, register decoding, and reassembly of chunked replies. Pure code with unit tests (`cargo test`). |
| `src/ble.rs` | Bluetooth worker on its own thread (tokio + `btleplug`): scanning, connecting, polling every 2 s, sending commands, and auto-reconnect. Talks to the window through channels. |
| `src/demo.rs` | Simulated station for `--demo`. |
| `src/tuya.rs` | Tuya Bluetooth protocol for the generator: AES-128-CBC encryption, login and session keys, fragmenting, datapoints. Unit-tested. |
| `src/gen_ble.rs` | Generator session: login handshake, pairing, live datapoint reports, start/stop and ECO commands, keep-alive and auto-reconnect, plus a simulated generator. |
| `src/gen_ui.rs` | Generator tab and setup screen. |
| `src/alerts.rs` | Decides when a level was crossed and sends desktop and phone notifications. Unit-tested. |
| `src/alerts_ui.rs` | Alerts tab. |
| `src/main.rs` | The window (`egui`/`eframe`): battery ring, power readings, switches, sliders and device picker. |

The station ID, generator settings, custom device names and alert settings are saved to your config folder (`%APPDATA%\fossibot-desktop\config.json` on Windows, `~/.config/fossibot-desktop/` on Linux, `~/Library/Application Support/fossibot-desktop/` on macOS).

## Credits
- Power station protocol: [ESP-FBot](https://github.com/ylianst/esp-fbot) (MIT).
- Generator (Tuya BLE) protocol: [ha_tuya_ble](https://github.com/PlusPlus-ua/ha_tuya_ble), [ha_mxpdrodsgen_ble](https://github.com/chedim/ha_mxpdrodsgen_ble) and [MAXpeedingrods-MXR-4000GT-ESP32-MQTT](https://github.com/hanneshoerti/MAXpeedingrods-MXR-4000GT-ESP32-MQTT) (all MIT).

This app is not affiliated with Fossibot, SYDPOWER, MaxPeedingRods or Tuya. Use the controls at your own risk.
