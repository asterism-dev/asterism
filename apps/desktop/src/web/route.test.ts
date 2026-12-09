import { describe, expect, it } from 'vitest';
import { pickLayout } from './route';

describe('pickLayout', () => {
  it('small screens go to the mobile layout', () => {
    expect(pickLayout(700)).toBe('mobile');
    expect(pickLayout(701)).toBe('web');
  });
});
