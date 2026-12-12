import { useParams } from '@solidjs/router';
import { AlertCircle, Images, Upload } from 'lucide-solid';
import { batch, createEffect, createSignal, on, onCleanup, onMount, Show } from 'solid-js';
import {
  captureEvent,
  getShareRouteTypeFromPath,
  registerPage,
  registerShareContext,
  unregisterPage,
  unregisterShareContext,
} from '~/analytics';
import { api, ApiError, MAX_ZIP_ASSETS, openShareApi, PasswordRequiredError } from '~/api/client';
import type { Asset } from '~/api/types';
import { t } from '~/i18n';
import AssetTimeline from '~/components/AssetTimeline';
import AssetViewer from '~/components/AssetViewer';
import DownloadProgress from '~/components/DownloadProgress';
import PasswordPrompt from '~/components/PasswordPrompt';
import ShareTopBar from '~/components/ShareTopBar';
import UploadModal, { type UploadModalActions } from '~/components/UploadModal';
import { useDemoShare, useShareCapture } from '~/demo/context';
import { watchShareAccess } from '~/api/watchShareAccess';
import { useMatchMedia } from '~/hooks/useMatchMedia';
import {
  appendGalleryMonth,
  assets,
  closeViewer,
  error,
  getSelectedAssets,
  isLoading,
  isSelectionMode,
  passwordRequired,
  selectedAsset,
  selectedAssetIndex,
  selectAsset,
  selectAll,
  setError,
  setIsLoading,
  setLoadedSharedLink,
  setPasswordRequired,
  setSharedLink,
  sharedLink,
  shareCapabilities,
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
  return <ShareExperience shareKey={params.key} />;
}

export function ShareExperience(props: { shareKey?: string }) {
  const demo = useDemoShare();
  const track = useShareCapture();
  setIsLoading(true);
  const wide = useMatchMedia('(min-width: 820px)');
  const dark = useMatchMedia('(prefers-color-scheme: dark)');
  const [downloadState, setDownloadState] = createSignal(emptyDownloadState());
  const [showUploadModal, setShowUploadModal] = createSignal(false);
  const [isDraggingFiles, setIsDraggingFiles] = createSignal(false);
  const [collapsed, setCollapsed] = createSignal(false);
  const [scrollEl, setScrollEl] = createSignal<HTMLDivElement>();
  const [monthTrigger, setMonthTrigger] = createSignal<HTMLDivElement>();
  const [loadingMonth, setLoadingMonth] = createSignal(false);
  const [monthFailed, setMonthFailed] = createSignal(false);
  const [selectingAll, setSelectingAll] = createSignal(false);
  const remainingMonths = () => sharedLink()?.remainingMonths ?? [];
  let loadedAssetIds = new Set<string>();
  let monthRequest: { load: AbortController; result: Promise<boolean> } | undefined;

  let activeLoad: AbortController | undefined;
  let uploadActions: UploadModalActions | undefined;
  let dragDepth = 0;

  onMount(() => {
    if (!demo) registerPage('share');
  });

  onCleanup(() => {
    activeLoad?.abort();
    if (demo) {
      setSharedLink(null);
      closeViewer();
      return;
    }
    unregisterShareContext();
    unregisterPage();
  });

  function handleScroll() {
    const el = scrollEl();
    if (!el) return;
    setCollapsed(el.scrollTop > 44);
  }

  const canDropFiles = () => canAddPhotos(Boolean(demo)) && !selectedAsset();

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

  function endShare(load: AbortController, needsPassword: boolean) {
    if (load !== activeLoad || load.signal.aborted) return;
    load.abort();
    loadedAssetIds.clear();
    batch(() => {
      setLoadedSharedLink(null);
      clearFileDrag();
      setShowUploadModal(false);
      setDownloadState(emptyDownloadState());
      setPasswordRequired(needsPassword);
      setError(needsPassword ? null : t().share.accessEnded);
    });
    unregisterShareContext();
  }

  function loadMore(): Promise<boolean> {
    const load = activeLoad;
    const link = sharedLink();
    const month = link?.remainingMonths?.[0];
    if (!load || load.signal.aborted || !link?.album || !month) return Promise.resolve(false);
    if (monthRequest?.load === load) return monthRequest.result;
    setMonthFailed(false);
    setLoadingMonth(true);
    const ids = loadedAssetIds;
    const result = api.getGalleryMonth(month, load.signal).then(page => {
      if (load.signal.aborted || ids !== loadedAssetIds) return false;
      if (page.linkId !== link.id || page.albumId !== link.album?.id) {
        endShare(load, false);
        return false;
      }
      const current = sharedLink();
      if (!current?.album || current.id !== link.id || current.remainingMonths?.[0] !== month) return false;
      setSharedLink(appendGalleryMonth(current, page.assets, ids));
      return true;
    }).catch((err: unknown) => {
      if (!load.signal.aborted && ids === loadedAssetIds) {
        if (err instanceof PasswordRequiredError || (err instanceof ApiError && [401, 403, 404, 410].includes(err.status))) {
          endShare(load, err instanceof PasswordRequiredError || (err instanceof ApiError && err.status === 401));
        } else {
          setMonthFailed(true);
        }
      }
      return false;
    }).finally(() => {
      if (monthRequest?.load === load) {
        monthRequest = undefined;
        setLoadingMonth(false);
      }
    });
    monthRequest = { load, result };
    return result;
  }

  createEffect(() => {
    const trigger = monthTrigger();
    const root = scrollEl();
    if (!trigger || !root || !remainingMonths().length || loadingMonth() || monthFailed()) return;
    if (typeof IntersectionObserver === 'undefined') return;
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) void loadMore();
    }, { root, rootMargin: '400px 0px' });
    observer.observe(trigger);
    onCleanup(() => observer.disconnect());
  });

  createEffect(() => {
    if (selectedAsset() && remainingMonths().length && selectedAssetIndex() >= assets().length - 2
        && !loadingMonth() && !monthFailed()) void loadMore();
  });

  async function refreshAfterUpload() {
    const load = activeLoad;
    const current = sharedLink();
    if (!load || load.signal.aborted || !current) return;
    const cutoff = current.remainingMonths?.[0];
    let refreshed = demo
      ? await demo.getSharedLink(load.signal)
      : await api.getSharedLink(load.signal, Boolean(cutoff));
    if (load.signal.aborted) return;
    if (refreshed.id !== current.id || refreshed.album?.id !== current.album?.id) {
      endShare(load, false);
      return;
    }
    const refreshedIds = new Set<string>();
    if (cutoff) {
      for (let month = refreshed.remainingMonths?.[0]; month && month > cutoff; month = refreshed.remainingMonths?.[0]) {
        const page = await api.getGalleryMonth(month, load.signal);
        if (load.signal.aborted) return;
        if (page.linkId !== refreshed.id || page.albumId !== refreshed.album?.id) {
          endShare(load, false);
          return;
        }
        refreshed = appendGalleryMonth(refreshed, page.assets, refreshedIds);
      }
    }
    if (!load.signal.aborted) {
      loadedAssetIds = refreshedIds;
      setMonthFailed(false);
      setSharedLink(refreshed);
    }
  }

  async function selectWholeAlbum() {
    const load = activeLoad;
    if (!load || selectingAll()) return;
    if (shareCapabilities().assetCount > MAX_ZIP_ASSETS) {
      setDownloadState({ ...emptyDownloadState(), isOpen: true, status: 'too-many' });
      return;
    }
    setSelectingAll(true);
    try {
      while (remainingMonths().length && !load.signal.aborted && isSelectionMode()) {
        if (!await loadMore()) return;
      }
      if (!load.signal.aborted && isSelectionMode()) selectAll();
    } finally {
      if (activeLoad === load) setSelectingAll(false);
    }
  }

  async function loadSharedLink(key = props.shareKey) {
    if (!demo && !key) return;

    activeLoad?.abort();
    const controller = new AbortController();
    activeLoad = controller;
    loadedAssetIds = new Set<string>();
    monthRequest = undefined;
    setLoadingMonth(false);
    setMonthFailed(false);
    setSelectingAll(false);
    setDownloadState(emptyDownloadState());
    clearFileDrag();
    if (!demo && key) {
      const shareType = window.location.pathname.startsWith('/s/') ? 's' : 'share';
      openShareApi(key, shareType);
    }
    setIsLoading(true);
    setError(null);
    setPasswordRequired(false);
    setSharedLink(null);

    try {
      const requestedAssetId = assetIdFromHash(window.location.hash);
      const link = demo
        ? await demo.getSharedLink(controller.signal)
        : await api.getSharedLink(controller.signal, !requestedAssetId);
      if (controller.signal.aborted || props.shareKey !== key) return;

      setLoadedSharedLink(link);
      if (demo) return;
      const stopWatching = watchShareAccess(link, needsPassword => endShare(controller, needsPassword));
      controller.signal.addEventListener('abort', stopWatching, { once: true });
      const count = shareCapabilities().assetCount;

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
      if (controller.signal.aborted || props.shareKey !== key) return;

      if (err instanceof PasswordRequiredError) {
        setPasswordRequired(true);
        track('share_password_required', {
          share_route_type: getShareRouteTypeFromPath(window.location.pathname),
        });
      } else {
        setError(err instanceof Error ? err.message : t().share.loadFailed);
        track('share_load_failed', {
          share_route_type: getShareRouteTypeFromPath(window.location.pathname),
        });
      }
    } finally {
      if (!controller.signal.aborted) {
        setIsLoading(false);
      }
    }
  }

  createEffect(on(() => props.shareKey, key => { void loadSharedLink(key); }));

  function runDownload(assetList: Asset[], source: DownloadSource) {
    const load = activeLoad;
    void downloadAssets(assetList, source, state => {
      if (load && !load.signal.aborted) setDownloadState(state);
    }, { media: demo, track, signal: load?.signal });
  }

  return (
    <>
      <Show when={!demo}>
        <title>{sharedLink()?.album?.albumName || t().share.documentTitleFallback} - Immich Public Proxy</title>
      </Show>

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
              onUploadClick={() => demo ? setShowUploadModal(true) : uploadActions?.openPicker()}
              onDownloadSelected={() => runDownload(getSelectedAssets(), 'selection')}
              onSelectAll={selectWholeAlbum}
              selectingAll={selectingAll()}
            />

            <div class="gallery" data-testid="share-gallery">
              <Show
                when={assets().length > 0}
                fallback={
                  <Show when={remainingMonths().length === 0}>
                    <div class="gallery-foot gallery-empty">
                      <div class="gallery-empty-icon">
                        <Images size={40} color="var(--fg-3)" stroke-width={1.5} />
                      </div>
                      <h2 class="gallery-empty-title">{t().share.emptyTitle}</h2>
                      <p class="gallery-empty-text">{t().share.emptyText}</p>
                    </div>
                  </Show>
                }
              >
                <AssetTimeline scrollContainer={scrollEl} />
              </Show>
              <Show when={remainingMonths().length > 0}>
                <div class="gallery-foot" ref={setMonthTrigger}>
                  <button type="button" class="landing-btn" disabled={loadingMonth()} onClick={() => void loadMore()}>
                    {loadingMonth() ? t().share.loadingMonth : monthFailed() ? t().share.retryMonth : t().share.loadMore}
                  </button>
                </div>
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
            onRefresh={refreshAfterUpload}
          />

          <DownloadProgress
            isOpen={downloadState().isOpen}
            progress={downloadState().progress}
            total={downloadState().total}
            status={downloadState().status}
            downloadUrl={downloadState().downloadUrl}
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
