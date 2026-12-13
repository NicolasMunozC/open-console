# Spike 04: Moonlight client against a slot

Date: 2026-12-12 · Task: `odd/tasks/phase-0-spikes.md` T4 (S4) · Slot: `spikes/01-slot-container/`

## Result

An Android phone running Moonlight added the slot by `IP:port` (`<host-lan-ip>:48989`, non-default port), paired with a PIN and streamed the slot's single app "Open Console" fluidly. The one-tap shortcut could not be created from this Moonlight Android build; the user deferred it (L7).

## Evidence (observed)

| Check | Observed |
| --- | --- |
| Pending pairing visible | `GET /api/pin` → `{"pairings":[{"address":"<device-a-ip>","id":"<pairing-id>","name":"<device-name>"}]}` |
| Pairing by API | `POST /api/pin {"pairing_id", "pin":"<pin>", "name":"android-phone"}` → `{"status":true}` |
| Paired clients | `GET /api/clients/list` → one cert, `android-phone`, enabled |
| Stream | Sunshine: `New streaming session started [active sessions: 1]`, `CLIENT CONNECTED`, `Creating encoder [hevc_nvenc]`, `Streaming bitrate is 14988000`, 1920x1080 |
| Quality | User: "Se ve fluido" (with `cap_sys_nice` dropped, see spike 01) |
| Quit | `CLIENT DISCONNECTED` after the user quit the app |
| Shortcut | User: "no se puede crear un acceso directo" in Moonlight Android |

## Findings

- **Pairing API changed**: this Sunshine requires `pairing_id` (32 hex chars) plus the PIN; the pending request, with the client's address and name, is listed by `GET /api/pin`. This is good for us: the daemon can see who is pairing and accept only the device assigned to an empty slot (R12), instead of any PIN.
- **Custom port works** in Moonlight Android with `IP:port`, so one port range per slot is viable.
- **Firewall**: ufw is active on the host; the phone reached the slot (pairing and stream succeeded).
- **One-tap entry (R13 flow)** is not available through Moonlight Android shortcuts. Options for later: our own client app (fork of Moonlight, GPL-3.0, compatible with our licence) or keeping the two taps (PC → "Open Console"). Deferred by the user.

## Not covered

- Second device trying to use the paired slot (needs the TV); with the pairing API above, the daemon would reject it by never approving a second `pairing_id` for that slot.
- Audio over the stream (T3).
