/**
 * The only module the page imports to talk to the desktop host.
 *
 * `#bridge-impl` is resolved by Vite:
 *   - development and tests -> ./bridge.fake.js
 *   - production build      -> ./bridge.tauri.js
 */
export { onConnection, onEvent, request, openFirewall, runDoctor, runDoctorAction } from '#bridge-impl';
