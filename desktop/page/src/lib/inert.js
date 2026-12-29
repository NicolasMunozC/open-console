/**
 * Attachment that keeps the `inert` attribute in the DOM (and therefore the
 * browser's inert subtree behaviour) without relying on the property
 * reflecting in jsdom.
 *
 * @param {boolean} active
 */
export function inertWhen(active) {
  return (/** @type {HTMLElement} */ node) => {
    if (active) node.setAttribute('inert', '');
    else node.removeAttribute('inert');
  };
}
