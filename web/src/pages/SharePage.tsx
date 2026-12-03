import { useParams } from '@solidjs/router';
import { AlertCircle, Images, Upload } from 'lucide-solid';
import { createEffect, createSignal, onCleanup, onMount, Show } from 'solid-js';
import {
  captureEvent,
  getShareRouteTypeFromPath,
  registerPage,
  registerShareContext,
  unregisterPage,
  unregisterShareContext,
} from '~/analytics';
import { api, PasswordRequiredError } from '~/api/client';
import type { Asset } from '~/api/types';
import { t } from '~/i18n';
import AssetTimeline from '~/components/AssetTimeline';
import AssetViewer from '~/components/AssetViewer';
import DownloadProgress from '~/components/DownloadProgress';
import PasswordPrompt from '~/components/PasswordPrompt';
import ShareTopBar from '~/components/ShareTopBar';
import UploadModal, { type UploadModalActions } from '~/components/UploadModal';
import { useMatchMedia } from '~/hooks/useMatchMedia';
import {
  assets,
  error,
  getSelectedAssets,
  isLoading,
  passwordRequired,
  selectedAsset,
  selectAsset,
  setError,
  setIsLoading,
  setLoadedSharedLink,
  setPasswordRequired,
  setSharedLink,
  sharedLink,
} from '~/store/share';
import { canAddPhotos, isUploadableMediaType } from '~/upload/intake';
import {
  downloadAssets,
  emptyDownloadState,
  type DownloadSource,
} from '~/utils/bulkDownload';
import { formatAlbumDateRange } from '~/utils/dateUtils';
import { assetIdFromHash } from '~/utils/viewerDeepLink';

export default function SharePage() {
  const params = useParams();
  const wide = useMatchMedia('(min-width: 820px)');
  const dark = useMatchMedia('(prefers-color-scheme: dark)');
  const [downloadState, setDownloadState] = createSignal(emptyDownloadState());
  const [showUploadModal, setShowUploadModal] = createSignal(false);
  const [isDraggingFiles, setIsDraggingFiles] = createSignal(false);
  const [collapsed, setCollapsed] = createSignal(false);
  const [scrollEl, setScrollEl] = createSignal<HTMLDivElement>();

  let loadSeq = 0;
  let uploadActions: UploadModalActions | undefined;
  let dragDepth = 0;

  onMount(() => {
    registerPage('share');
  });

  onCleanup(() => {
    unregisterShareContext();
    unregisterPage();
  });

  function handleScroll() {
    const el = scrollEl();
    if (!el) return;
    setCollapsed(el.scrollTop > 44);
  }

  const canDropFiles = () => canAddPhotos() && !selectedAsset();

  function handleFileDrag(event: DragEvent) {
    const transfer = event.dataTransfer;
    if (!transfer?.types.includes('Files')) return;
    event.preventDefault();
    const acceptsDrop =
      canDropFiles() &&
      (transfer.items.length === 0 ||
        Array.from(transfer.items).some(
          (item) => item.kind === 'file' && (item.type === '' || isUploadableMediaType(item.type))
        ));
    transfer.dropEffect = acceptsDrop ? 'copy' : 'none';
    if (acceptsDrop && event.type === 'dragenter') {
      dragDepth += 1;
      setIsDraggingFiles(true);
    }
  }

  function handleFileDragLeave() {
    if (dragDepth === 0) return;
    dragDepth -= 1;
    if (dragDepth === 0) setIsDraggingFiles(false);
  }

  function clearFileDrag() {
    dragDepth = 0;
    setIsDraggingFiles(false);
  }

  function handleAlbumDrop(event: DragEvent) {
    clearFileDrag();
    if (event.defaultPrevented) return;
    const files = event.dataTransfer?.files;
    if (!files?.length) return;
    event.preventDefault();
    if (canDropFiles()) uploadActions?.addFiles(files);
  }

  async function loadSharedLink(requestKey?: string) {
    const key = requestKey ?? params.key;
    if (!key) return;

    const seq = ++loadSeq;
    clearFileDrag();
    const shareType = window.location.pathname.startsWith('/s/') ? 's' : 'share';
    api.setShareKey(key, shareType);
    setIsLoading(true);
    setError(null);
    setPasswordRequired(false);
    setSharedLink(null);

    try {
      const link = await api.getSharedLink();
      if (seq !== loadSeq || params.key !== key) return;

      setLoadedSharedLink(link);
      const count = assets().length;

      // Asset hashes are stable deep links. Remove the incoming hash before
      // opening so the viewer can add its own history entry and browser Back
      // returns to this gallery instead of navigating away from the share.
      const requestedAssetId = assetIdFromHash(window.location.hash);
      if (requestedAssetId) {
        const assetIndex = assets().findIndex((asset) => asset.id === requestedAssetId);
        if (assetIndex >= 0) {
          window.history.replaceState(
            window.history.state,
            '',
            window.location.pathname + window.location.search
          );
          selectAsset(assets()[assetIndex], assetIndex);
        }
      }
      const shareRouteType = getShareRouteTypeFromPath(window.location.pathname);

      registerShareContext({
        share_route_type: shareRouteType,
        link_type: link.type,
        asset_count: count,
        allow_upload: link.allowUpload,
        allow_download: link.allowDownload,
        show_metadata: link.showMetadata,
      });
      captureEvent('share_loaded', {
        share_route_type: shareRouteType,
        link_type: link.type,
        asset_count: count,
        allow_upload: link.allowUpload,
        allow_download: link.allowDownload,
        show_metadata: link.showMetadata,
      });
    } catch (err) {
      if (seq !== loadSeq || params.key !== key) return;

      if (err instanceof PasswordRequiredError) {
        setPasswordRequired(true);
        captureEvent('share_password_required', {
          share_route_type: getShareRouteTypeFromPath(window.location.pathname),
        });
      } else {
        setError(err instanceof Error ? err.message : t().share.loadFailed);
        captureEvent('share_load_failed', {
          share_route_type: getShareRouteTypeFromPath(window.location.pathname),
        });
      }
    } finally {
      if (seq === loadSeq) {
        setIsLoading(false);
      }
    }
  }

  createEffect(() => {
    const key = params.key;
    if (key) {
      void loadSharedLink(key);
    }
  });

  function runDownload(assetList: Asset[], source: DownloadSource) {
    void downloadAssets(assetList, source, setDownloadState);
  }

  return (
    <>
      <title>{sharedLink()?.album?.albumName || t().share.documentTitleFallback} - Immich Public Proxy</title>

      <Show when={isLoading()}>
        <div class="share-state">
          <div class="share-state-card">
            <div class="share-state-spinner">
              <div class="share-state-spinner-ring" />
            </div>
            <p>{t().share.loading}</p>
          </div>
        </div>
      </Show>

      <Show when={!isLoading() && passwordRequired()}>
        <div class="share-state">
          <PasswordPrompt onSuccess={() => loadSharedLink()} />
        </div>
      </Show>

      <Show when={!isLoading() && !passwordRequired() && error()}>
        <div class="share-state">
          <div class="share-state-card">
            <div class="share-state-spinner share-state-spinner--error">
              <AlertCircle size={28} color="#c0392b" />
            </div>
            <h1>{t().share.unableToLoad}</h1>
            <p>{error()}</p>
            <button type="button" class="landing-btn" onClick={() => loadSharedLink()}>
              {t().share.tryAgain}
            </button>
          </div>
        </div>
      </Show>

      <Show when={!isLoading() && !passwordRequired() && !error() && sharedLink()}>
        <div
          class="album"
          classList={{ 'is-upload-open': showUploadModal() }}
          data-theme={dark() ? 'dark' : 'light'}
          data-wide={wide() ? '1' : '0'}
          onDragEnter={handleFileDrag}
          onDragOver={handleFileDrag}
          onDragLeave={handleFileDragLeave}
          onDragEnd={clearFileDrag}
          onDrop={handleAlbumDrop}
        >
          <div class="album-scroll scrollbar-hide" ref={setScrollEl} onScroll={handleScroll}>
            <ShareTopBar
              dateRange={formatAlbumDateRange(assets())}
              wide={wide()}
              collapsed={collapsed()}
              onUploadClick={() => uploadActions?.openPicker()}
              onDownloadSelected={() => runDownload(getSelectedAssets(), 'selection')}
            />

            <div class="gallery" data-testid="share-gallery">
              <Show
                when={assets().length > 0}
                fallback={
                  <div class="gallery-foot gallery-empty">
                    <div class="gallery-empty-icon">
                      <Images size={40} color="var(--fg-3)" stroke-width={1.5} />
                    </div>
                    <h2 class="gallery-empty-title">{t().share.emptyTitle}</h2>
                    <p class="gallery-empty-text">{t().share.emptyText}</p>
                  </div>
                }
              >
                <AssetTimeline scrollContainer={scrollEl} />
              </Show>
            </div>
          </div>

          <Show when={isDraggingFiles() && canDropFiles()}>
            <div class="upload-drop-overlay" role="status" data-testid="upload-drop-overlay">
              <div class="upload-drop-message">
                <Upload size={30} aria-hidden="true" />
                <strong>{t().upload.dropToUpload}</strong>
                <span>{t().upload.photosAndVideos}</span>
              </div>
            </div>
          </Show>

          <UploadModal
            ref={(actions) => {
              uploadActions = actions;
            }}
            isOpen={showUploadModal()}
            onOpen={() => setShowUploadModal(true)}
            onClose={() => setShowUploadModal(false)}
          />

          <DownloadProgress
            isOpen={downloadState().isOpen}
            progress={downloadState().progress}
            total={downloadState().total}
            status={downloadState().status}
            onClose={() => setDownloadState(emptyDownloadState())}
          />

          <Show when={selectedAsset()}>
            <AssetViewer />
          </Show>
        </div>
      </Show>
    </>
  );
}
