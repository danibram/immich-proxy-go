import { Archive, Check } from 'lucide-solid';
import { Component, Show } from 'solid-js';
import { MAX_ZIP_ASSETS } from '~/api/client';
import { t } from '~/i18n';
import type { DownloadStatus } from '~/utils/bulkDownload';

interface DownloadProgressProps {
  isOpen: boolean;
  progress: number;
  total: number;
  status: DownloadStatus;
  downloadUrl: string;
  onClose: () => void;
}

const DownloadProgress: Component<DownloadProgressProps> = (props) => {
  const percentage = () => (props.total > 0 ? Math.round((props.progress / props.total) * 100) : 0);
  const isReady = () => props.status === 'ready';
  const isFailed = () => props.status === 'failed' || props.status === 'too-many';
  const title = () => {
    const messages = t().downloadProgress;
    switch (props.status) {
      case 'ready': return messages.ready;
      case 'failed': return messages.failed;
      case 'packaging': return messages.packaging;
      case 'too-many': return messages.tooMany(MAX_ZIP_ASSETS);
      default: return messages.preparingFiles;
    }
  };

  const subtitle = () => {
    if (isReady()) {
      return t().downloadProgress.itemsZip(props.total);
    }
    if (props.status === 'processing') {
      return t().downloadProgress.preparing(props.progress, props.total);
    }
    if (props.status === 'starting') return t().downloadProgress.starting;
    return '';
  };

  return (
    <Show when={props.isOpen}>
      <div class="dl-scrim">
        <div class="dl-modal">
          <div class={`dl-ico ${isReady() ? 'is-ready' : ''}`}>
            {isReady() ? (
              <Check size={30} stroke-width={2.2} />
            ) : (
              <Archive size={30} stroke-width={2.2} />
            )}
          </div>
          <div class="dl-title" role="status">{title()}</div>
          <Show when={subtitle()}>
            <div class="dl-sub">{subtitle()}</div>
          </Show>
          <Show when={!isFailed()}>
            <div class="dl-bar">
              <div class="dl-fill" style={{ width: `${isReady() ? 100 : Math.min(100, percentage())}%` }} />
            </div>
          </Show>
          <Show when={isReady() && props.downloadUrl}>
            <a class="dl-retry" href={props.downloadUrl} download="immich-download.zip" rel="noopener">
              {t().downloadProgress.retry}
            </a>
          </Show>
          <Show when={isReady() || isFailed()}>
            <button type="button" class="dl-done" onClick={props.onClose}>
              {t().downloadProgress.done}
            </button>
          </Show>
        </div>
      </div>
    </Show>
  );
};

export default DownloadProgress;
