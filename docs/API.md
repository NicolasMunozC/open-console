# `ocd` local API (draft)

Status: draft for phase 1. Filled in by T5 of `odd/tasks/phase-1-remote-session.md`.

## Transport

JSON over a Unix socket, plus a WebSocket for events (plan.md, Stack). Two kinds of socket:

| Socket | Who connects | Scope |
| --- | --- | --- |
| Admin socket in `$XDG_RUNTIME_DIR/open-console/ocd.sock` | Desktop app, scripts | Everything |
| Slot socket, one per slot, mounted into that slot only | The launcher inside the slot | Only its own slot: the slot identity comes from which socket was used, never from the request |

## Planned endpoints (phase 1)

| Endpoint | Socket | Purpose |
| --- | --- | --- |
| `GET /profiles` | slot, admin | Profiles with their state (free, or in use and by which slot) |
| `POST /session/profile` | slot | Reserve a profile for this slot and mount its sandbox; fails if the profile is in use elsewhere |
| `DELETE /session/profile` | slot | Release the profile and stop its processes |
| `GET /games` | slot | Installed games the current profile can launch |
| `POST /games/{id}/launch` | slot | Launch a game in the current profile |
| `GET /slots`, `POST /slots/{id}/start`, `POST /slots/{id}/stop` | admin | Slot lifecycle |

Error bodies, event names and exact schemas are defined when each endpoint is implemented.
