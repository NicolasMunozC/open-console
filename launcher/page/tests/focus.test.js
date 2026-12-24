import { describe, it, expect } from 'vitest';
import {
  clampIndex,
  reconcileIndex,
  neighborIndex,
  jumpIndex,
  wrapIndex,
} from '../src/lib/focus.js';

const items = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
const keyOf = (x) => x.id;

describe('focus helpers', () => {
  it('clamps indices to the list', () => {
    expect(clampIndex(-3, 3)).toBe(0);
    expect(clampIndex(7, 3)).toBe(2);
    expect(clampIndex(2, 0)).toBe(0);
  });

  it('keeps the same key when the list changes order', () => {
    const reordered = [{ id: 'c' }, { id: 'a' }, { id: 'b' }];
    expect(reconcileIndex(reordered, keyOf, 'b', 1)).toBe(2);
  });

  it('falls back to the previous index when the key disappears', () => {
    expect(reconcileIndex(items, keyOf, 'gone', 2)).toBe(2);
    expect(reconcileIndex([{ id: 'a' }], keyOf, 'b', 5)).toBe(0);
    expect(reconcileIndex([], keyOf, 'a', 3)).toBe(0);
    expect(reconcileIndex(items, keyOf, null, 1)).toBe(1);
  });

  it('moves neighbours with clamping or wrapping', () => {
    expect(neighborIndex(0, -1, 3)).toBe(0);
    expect(neighborIndex(2, 1, 3)).toBe(2);
    expect(neighborIndex(1, 1, 3)).toBe(2);
    expect(neighborIndex(0, -1, 3, true)).toBe(2);
    expect(neighborIndex(2, 1, 3, true)).toBe(0);
    expect(neighborIndex(0, 1, 0)).toBe(0);
  });

  it('jumps by pages without leaving the list', () => {
    expect(jumpIndex(0, 1, 4, 12)).toBe(4);
    expect(jumpIndex(11, 1, 4, 12)).toBe(11);
    expect(jumpIndex(0, -1, 4, 12)).toBe(0);
    expect(jumpIndex(5, -1, 4, 12)).toBe(1);
    expect(jumpIndex(0, 1, 3, 0)).toBe(0);
  });

  it('wraps small option lists', () => {
    expect(wrapIndex(0, 1, 3)).toBe(1);
    expect(wrapIndex(0, -1, 3)).toBe(2);
    expect(wrapIndex(2, 1, 3)).toBe(0);
    expect(wrapIndex(0, 1, 0)).toBe(0);
  });
});
