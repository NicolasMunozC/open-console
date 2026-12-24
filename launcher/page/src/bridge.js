/**
 * The only file the page imports to talk to the launcher logic.
 *
 * `#bridge-impl` is resolved by Vite:
 *   - development, tests and layout checks -> ./bridge.fake.js
 *   - production build                    -> ./bridge.tauri.js
 */
export { onState, onInput, send } from '#bridge-impl';
