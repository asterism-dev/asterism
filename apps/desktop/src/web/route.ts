const MOBILE_MAX_WIDTH = 700;

export function pickLayout(width: number): 'web' | 'mobile' {
  return width <= MOBILE_MAX_WIDTH ? 'mobile' : 'web';
}
