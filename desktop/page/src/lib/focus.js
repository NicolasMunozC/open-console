/**
 * Decide whether an action completion should restore focus to its control.
 * Only restore when focus was on that control and was lost (normally because
 * the control was disabled while busy); never steal focus from another
 * control or from an open dialog.
 *
 * @param {{ hadFocus: boolean, dialogOpen: boolean, button: HTMLElement | null, activeElement: Element | null }} input
 */
export function shouldRestoreFocus({ hadFocus, dialogOpen, button, activeElement }) {
  if (!hadFocus || dialogOpen) return false;
  if (!button || !button.isConnected) return false;
  if (activeElement === button) return false;
  const document = button.ownerDocument;
  if (!document) return false;
  return (
    activeElement === null ||
    activeElement === document.body ||
    activeElement === document.documentElement
  );
}
