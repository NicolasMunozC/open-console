import { describe, it, expect } from 'vitest';
import {
  PALETTE_COUNT,
  AVATAR_COLOR_COUNT,
  artPaletteIndex,
  avatarColorIndex,
  initialOf,
} from '../src/lib/art.js';

describe('generated art helpers', () => {
  it('derives a stable palette from a name', () => {
    expect(artPaletteIndex('Minecraft')).toBe(artPaletteIndex('Minecraft'));
    expect(artPaletteIndex('Minecraft')).toBeGreaterThanOrEqual(0);
    expect(artPaletteIndex('Minecraft')).toBeLessThan(PALETTE_COUNT);
    expect(artPaletteIndex('')).toBe(artPaletteIndex('?'));
    const seen = new Set();
    for (let i = 0; i < 100; i++) seen.add(artPaletteIndex(`Juego ${i}`));
    expect(seen.size).toBeGreaterThan(1);
  });

  it('derives a stable avatar colour from an id', () => {
    expect(avatarColorIndex('alex')).toBe(avatarColorIndex('alex'));
    expect(avatarColorIndex('alex')).toBeGreaterThanOrEqual(0);
    expect(avatarColorIndex('alex')).toBeLessThan(AVATAR_COLOR_COUNT);
    const seen = new Set();
    for (let i = 0; i < 60; i++) seen.add(avatarColorIndex(`perfil-${i}`));
    expect(seen.size).toBeGreaterThan(1);
  });

  it('takes the first grapheme as uppercase initial', () => {
    expect(initialOf('ana')).toBe('A');
    expect(initialOf('  lucas')).toBe('L');
    expect(initialOf('élite')).toBe('É');
    expect(initialOf('')).toBe('?');
    expect(initialOf('   ')).toBe('?');
    expect(initialOf('😀 amigo')).toBe('😀');
  });
});
