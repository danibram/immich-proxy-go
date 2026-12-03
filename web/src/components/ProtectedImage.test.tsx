import { render } from '@solidjs/testing-library';
import { expect, it, vi } from 'vitest';
import ProtectedImage from './ProtectedImage';

it('reports a missing canvas context to the image retry handler', () => {
  const img = document.createElement('img');
  vi.stubGlobal('Image', class { constructor() { return img; } });
  const context = vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
  try {
    const onError = vi.fn();
    render(() => <ProtectedImage src="/preview.jpg" alt="Photo" onError={onError} />);
    img.dispatchEvent(new Event('load'));
    expect(onError).toHaveBeenCalledOnce();
  } finally {
    context.mockRestore();
    vi.unstubAllGlobals();
  }
});
