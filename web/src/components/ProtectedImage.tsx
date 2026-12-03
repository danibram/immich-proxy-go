import { Component, createEffect, createSignal, onCleanup } from 'solid-js';

interface ProtectedImageProps {
  src: string;
  alt: string;
  class?: string;
  onLoad?: () => void;
  onError?: () => void;
}

const ProtectedImage: Component<ProtectedImageProps> = (props) => {
  let canvasRef: HTMLCanvasElement | undefined;
  const [loaded, setLoaded] = createSignal(false);

  createEffect(() => {
    setLoaded(false);
    const img = new Image();
    img.crossOrigin = 'anonymous';

    img.onload = () => {
      if (!canvasRef) return;

      const ctx = canvasRef.getContext('2d');
      if (!ctx) {
        props.onError?.();
        return;
      }

      canvasRef.width = img.naturalWidth;
      canvasRef.height = img.naturalHeight;

      ctx.drawImage(img, 0, 0);

      setLoaded(true);
      props.onLoad?.();
    };

    img.onerror = () => {
      props.onError?.();
    };

    img.src = props.src;

    onCleanup(() => {
      img.onload = null;
      img.onerror = null;
    });
  });

  return (
    <canvas
      ref={canvasRef}
      class={props.class}
      style={{
        opacity: loaded() ? 1 : 0,
        transition: 'opacity 300ms',
        'max-width': '100%',
        'max-height': '100%',
        'object-fit': 'contain',
      }}
      role="img"
      aria-label={props.alt}
      onContextMenu={(e) => e.preventDefault()}
      onDragStart={(e) => e.preventDefault()}
    />
  );
};

export default ProtectedImage;
