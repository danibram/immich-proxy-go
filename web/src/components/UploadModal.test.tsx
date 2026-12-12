import { fireEvent, render, screen, waitFor } from '@solidjs/testing-library';
import { createRoot } from 'solid-js';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '~/api/client';
import { setIsUploading } from '~/store/share';
import UploadModal from './UploadModal';

vi.mock('~/api/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('~/api/client')>();
  return {
    ...actual,
    api: {
      uploadAsset: vi.fn(),
      uploadChunk: vi.fn(),
      getSharedLink: vi.fn(),
    },
  };
});

function mockLink() {
  vi.mocked(api.getSharedLink).mockResolvedValue({
    id: 'link-1',
    key: 'test',
    type: 'INDIVIDUAL',
    allowDownload: true,
    allowUpload: true,
    showMetadata: true,
    assets: [],
  } as never);
}

describe('UploadModal Component', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    setIsUploading(false);
    localStorage.removeItem('ipp:upload-retry-delays-ms');
  });

  it('is hidden when isOpen is false', () => {
    createRoot((dispose) => {
      const { container } = render(() => <UploadModal isOpen={false} onClose={() => { }} />);
      expect(container.querySelector('[data-testid="upload-modal"]')).toBeNull();
      dispose();
    });
  });

  it('is visible when isOpen is true', () => {
    createRoot((dispose) => {
      render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      expect(screen.getByText('Upload items')).toBeInTheDocument();
      dispose();
    });
  });

  it('shows drag and drop area', () => {
    createRoot((dispose) => {
      render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      expect(screen.getByText('Drag and drop')).toBeInTheDocument();
      expect(screen.getByText('Photos and videos')).toBeInTheDocument();
      dispose();
    });
  });

  it('shows browse button', () => {
    createRoot((dispose) => {
      render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      expect(screen.getAllByRole('button', { name: /browse files/i }).length).toBeGreaterThan(0);
      dispose();
    });
  });

  it('calls onClose when the close button is clicked', () => {
    createRoot((dispose) => {
      const onClose = vi.fn();
      render(() => <UploadModal isOpen={true} onClose={onClose} />);

      fireEvent.click(screen.getByRole('button', { name: 'Close' }));
      expect(onClose).toHaveBeenCalledTimes(1);
      dispose();
    });
  });

  it('has hidden file input for selecting files', () => {
    createRoot((dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;
      expect(fileInput).toBeInTheDocument();
      expect(fileInput.multiple).toBe(true);
      expect(fileInput.accept).toBe('image/*,video/*');
      dispose();
    });
  });

  it('shows that it is waiting for the picker and clears the message on cancel', () => {
    render(() => <UploadModal isOpen={true} onClose={() => {}} />);
    const browse = screen.getByRole('button', { name: 'Browse files' });
    const fileInput = document.querySelector('input[type="file"]');
    if (!fileInput) throw new Error('Missing file input');

    fireEvent.click(browse);
    expect(screen.getByRole('status')).toHaveTextContent('Waiting for files from the picker…');
    expect(screen.queryByTestId('upload-aggregate')).not.toBeInTheDocument();

    fireEvent(fileInput, new Event('cancel', { bubbles: true }));
    expect(screen.queryByText('Waiting for files from the picker…')).not.toBeInTheDocument();
    expect(browse).toBeEnabled();
    expect(api.uploadAsset).not.toHaveBeenCalled();
  });

  it('starts direct uploads without hashing the selection', () => {
    vi.mocked(api.uploadAsset).mockImplementation(() => new Promise(() => {}));
    const { container } = render(() => <UploadModal isOpen={true} onClose={() => {}} />);
    const fileInput = container.querySelector('input[type="file"]');
    if (!fileInput) throw new Error('Missing file input');
    const files = Array.from({ length: 200 }, (_, index) =>
      new File(['photo'], `photo-${index}.jpg`, { type: 'image/jpeg' })
    );

    fireEvent.click(screen.getByText('Drag and drop'));
    expect(screen.getByRole('status')).toHaveTextContent('Waiting for files from the picker…');

    fireEvent.change(fileInput, { target: { files } });
    expect(screen.queryByText('Waiting for files from the picker…')).not.toBeInTheDocument();
    expect(screen.getByTestId('upload-count')).toHaveTextContent('0 of 200');
    expect(screen.queryByText('Preparing files…')).not.toBeInTheDocument();
    expect(api.uploadAsset).toHaveBeenCalled();
    expect(vi.mocked(api.uploadAsset).mock.calls[0][1]?.checksum).toBeUndefined();
  });

  it('handles file selection', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);
    mockUpload.mockResolvedValue({ id: 'asset-1' });
    mockLink();

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      const file = new File(['test'], 'photo.jpg', { type: 'image/jpeg' });

      Object.defineProperty(fileInput, 'files', {
        value: [file],
      });
      fireEvent.change(fileInput);

      await waitFor(() => {
        expect(screen.getByText('photo.jpg')).toBeInTheDocument();
      });

      dispose();
    });
  });

  it('filters non-image/video files', async () => {
    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      const textFile = new File(['test'], 'document.txt', { type: 'text/plain' });
      const imageFile = new File(['test'], 'photo.jpg', { type: 'image/jpeg' });

      Object.defineProperty(fileInput, 'files', {
        value: [textFile, imageFile],
      });
      fireEvent.change(fileInput);

      await waitFor(() => {
        expect(screen.getByText('photo.jpg')).toBeInTheDocument();
        expect(screen.queryByText('document.txt')).not.toBeInTheDocument();
      });

      dispose();
    });
  });

  it('shows upload progress', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);

    let progressCallback: ((progress: number) => void) | undefined;
    mockUpload.mockImplementation((file, options) => {
      progressCallback = options?.onProgress;
      return new Promise(() => { });
    });

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;
      const file = new File(['test'], 'photo.jpg', { type: 'image/jpeg' });

      Object.defineProperty(fileInput, 'files', {
        value: [file],
      });
      fireEvent.change(fileInput);

      await waitFor(() => {
        expect(mockUpload).toHaveBeenCalled();
      });

      progressCallback!(50);
      await waitFor(() => {
        expect(screen.getByText('50%')).toBeInTheDocument();
      });

      dispose();
    });
  });

  it('continues draining files added while an upload is already running', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);
    const uploads: Array<() => void> = [];

    mockUpload.mockImplementation(
      () =>
        new Promise((resolve) => {
          uploads.push(() => resolve({ id: `asset-${uploads.length}` }));
        })
    );
    mockLink();

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      Object.defineProperty(fileInput, 'files', {
        value: [new File(['first'], 'first.jpg', { type: 'image/jpeg' })],
        configurable: true,
      });
      fireEvent.change(fileInput);

      await waitFor(() => expect(mockUpload).toHaveBeenCalledTimes(1));

      Object.defineProperty(fileInput, 'files', {
        value: [new File(['second'], 'second.jpg', { type: 'image/jpeg' })],
        configurable: true,
      });
      fireEvent.change(fileInput);

      await waitFor(() => expect(mockUpload).toHaveBeenCalledTimes(2));
      uploads[0]();
      uploads[1]();
      await waitFor(() => expect(api.getSharedLink).toHaveBeenCalled());

      dispose();
    });
  });

  it('shows a duplicate returned by the upload', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);
    mockUpload.mockResolvedValue({ status: 'duplicate' });
    mockLink();

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      Object.defineProperty(fileInput, 'files', {
        value: [new File(['dup'], 'dup.jpg', { type: 'image/jpeg' })],
        configurable: true,
      });
      fireEvent.change(fileInput);

      await waitFor(() => {
        expect(screen.getByText('Duplicate file')).toBeInTheDocument();
        expect(screen.getByText('Clear completed (1)')).toBeInTheDocument();
      });
      expect(mockUpload).toHaveBeenCalledOnce();
      const tile = container.querySelector('[data-testid="upload-tile"]');
      expect(tile?.getAttribute('data-status')).toBe('duplicate');

      dispose();
    });
  });

  it('sends the computed checksum only with the first chunk', async () => {
    const limits = ['ipp-upload-chunk-size', 'ipp-upload-chunked-max'].map((name, i) => {
      const tag = document.createElement('meta');
      tag.name = name;
      tag.content = i ? '6' : '2';
      document.head.appendChild(tag);
      return tag;
    });
    try {
      const upload = vi.mocked(api.uploadChunk);
      upload.mockResolvedValueOnce(undefined).mockResolvedValueOnce({ id: 'asset-1' });
      mockLink();
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => {}} />);
      const input = container.querySelector('input[type="file"]') as HTMLInputElement;
      const file = new File(['abc'], 'photo.jpg', { type: 'image/jpeg' });
      fireEvent.change(input, { target: { files: [file] } });

      await waitFor(() => expect(upload).toHaveBeenCalledTimes(2));
      expect(upload.mock.calls[0][0].meta?.checksum).toBe('a9993e364706816aba3e25717850c26c9cd0d89d');
      expect(upload.mock.calls[1][0].meta).toBeUndefined();
      expect(api.uploadAsset).not.toHaveBeenCalled();
    } finally {
      limits.forEach(tag => tag.remove());
    }
  });

  it('continues the queue past a permanently failed file and renders the i18n caption', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);

    mockUpload.mockImplementation((file) =>
      file.name === 'bad.jpg'
        ? Promise.reject(new ApiError(413, '<html>File too large</html>'))
        : Promise.resolve({ id: 'asset-ok' })
    );
    mockLink();

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      Object.defineProperty(fileInput, 'files', {
        value: [
          new File(['bad'], 'bad.jpg', { type: 'image/jpeg' }),
          new File(['good'], 'good.jpg', { type: 'image/jpeg' }),
        ],
        configurable: true,
      });
      fireEvent.change(fileInput);

      await waitFor(() => expect(mockUpload).toHaveBeenCalledTimes(2));
      await waitFor(() => {
        expect(screen.getByText('Too large')).toBeInTheDocument();
        expect(screen.getByText('Clear completed (1)')).toBeInTheDocument();
      });
      expect(screen.queryByText(/File too large/)).not.toBeInTheDocument();
      expect(api.getSharedLink).toHaveBeenCalled();

      dispose();
    });
  });

  it('shows the retrying state while the queue waits out a transient failure', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);
    localStorage.setItem('ipp:upload-retry-delays-ms', '10,10');

    mockUpload
      .mockRejectedValueOnce(new ApiError(503, 'Unavailable'))
      .mockImplementation(() => new Promise(() => { }));

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      Object.defineProperty(fileInput, 'files', {
        value: [new File(['x'], 'photo.jpg', { type: 'image/jpeg' })],
        configurable: true,
      });
      fireEvent.change(fileInput);

      await waitFor(() => expect(mockUpload).toHaveBeenCalledTimes(1));
      await waitFor(() => {
        expect(screen.getByTestId('upload-retrying')).toHaveTextContent('Retrying (2/3)…');
      });

      dispose();
    });
  });

  it('re-queues failed files when the retry button is clicked', async () => {
    const mockUpload = vi.mocked(api.uploadAsset);

    mockUpload
      .mockRejectedValueOnce(new ApiError(400, 'Bad request'))
      .mockResolvedValueOnce({ id: 'asset-1' });
    mockLink();

    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);
      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      Object.defineProperty(fileInput, 'files', {
        value: [new File(['x'], 'photo.jpg', { type: 'image/jpeg' })],
        configurable: true,
      });
      fireEvent.change(fileInput);

      const retryButton = await screen.findByTestId('upload-retry-failed');
      expect(retryButton).toHaveTextContent('Retry failed (1)');

      fireEvent.click(retryButton);

      await waitFor(() => expect(mockUpload).toHaveBeenCalledTimes(2));
      await waitFor(() => {
        expect(screen.queryByTestId('upload-retry-failed')).not.toBeInTheDocument();
        expect(screen.getByText('Clear completed (1)')).toBeInTheDocument();
      });

      dispose();
    });
  });

  it('disables the close button during upload and ignores clicks on it', async () => {
    setIsUploading(true);

    createRoot((dispose) => {
      const onClose = vi.fn();
      render(() => <UploadModal isOpen={true} onClose={onClose} />);

      const closeButton = screen.getByRole('button', { name: 'Close' }) as HTMLButtonElement;
      expect(closeButton.disabled).toBe(true);
      fireEvent.click(closeButton);
      expect(onClose).not.toHaveBeenCalled();
      dispose();
    });
  });

  it('changes drag text on drag over', async () => {
    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const dropZone = container.querySelector('.dropzone');
      expect(dropZone).not.toBeNull();

      fireEvent.dragEnter(dropZone!);
      await waitFor(() => {
        expect(screen.getByText('Drop files here')).toBeInTheDocument();
      });
      expect(screen.queryByText('Drag and drop')).not.toBeInTheDocument();

      dispose();
    });
  });
});

describe('File Size Formatting', () => {
  it('shows file size correctly', async () => {
    await createRoot(async (dispose) => {
      const { container } = render(() => <UploadModal isOpen={true} onClose={() => { }} />);

      const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;

      const fileContent = new Array(1024 * 1024).fill('x').join('');
      const file = new File([fileContent], 'large.jpg', { type: 'image/jpeg' });

      Object.defineProperty(fileInput, 'files', {
        value: [file],
      });
      fireEvent.change(fileInput);

      await waitFor(() => {
        expect(screen.getByText(/MB/)).toBeInTheDocument();
      });

      dispose();
    });
  });
});
