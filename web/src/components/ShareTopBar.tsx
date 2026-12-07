import { Check, Download, Plus, SquareCheckBig, X } from 'lucide-solid';
import { Show, type JSX } from 'solid-js';
import { useDemoShare, useShareCapture } from '~/demo/context';
import { t } from '~/i18n';
import {
  albumName,
  assets,
  clearSelection,
  isSelectionMode,
  selectAll,
  selectedCount,
  setIsSelectionMode,
  shareCapabilities,
  sharedLink,
} from '~/store/share';
import { canAddPhotos } from '~/upload/intake';

interface Props {
  dateRange: string | null;
  wide: boolean;
  collapsed: boolean;
  onUploadClick?: () => void;
  onDownloadSelected: () => void;
  onSelectAll?: () => void;
  selectingAll?: boolean;
}

function itemCountLabel() {
  return t().topbar.itemCount(shareCapabilities().assetCount);
}

function AlbumIdentity(props: Pick<Props, 'dateRange'>) {
  const demo = useDemoShare();
  return (
    <div class="tb-id">
      <div class="tb-idtext">
        <h1 class="tb-title" data-testid="album-title">
          {demo?.albumName() ?? albumName()}
        </h1>
        <div class="tb-meta" data-testid="album-meta">
          {itemCountLabel()}
          <Show when={assets().length > 0 && props.dateRange}>
            <span class="tb-dot" />
            <span class="tb-date-range">{props.dateRange}</span>
          </Show>
        </div>
      </div>
    </div>
  );
}

function SelectButton() {
  const captureEvent = useShareCapture();
  function enterSelectionMode() {
    captureEvent('selection_mode_enabled', { source: 'header' });
    setIsSelectionMode(true);
  }
  return (
    <IconBtn label={t().topbar.select} onClick={enterSelectionMode}>
      <SquareCheckBig size={20} stroke-width={2} />
    </IconBtn>
  );
}

function AddPhotosButton(props: { compact: boolean; onClick?: () => void }) {
  const demo = useDemoShare();
  return (
    <Show when={canAddPhotos(Boolean(demo))}>
      <button
        type="button"
        class={`tb-tbtn primary ${props.compact ? 'is-compact' : ''}`}
        aria-label={t().topbar.addPhotos}
        title={t().topbar.addPhotos}
        onClick={() => props.onClick?.()}
      >
        <Plus size={18} stroke-width={2.2} />
        <Show when={!props.compact}>{t().topbar.addPhotos}</Show>
      </button>
    </Show>
  );
}

function IconBtn(props: { label: string; onClick: () => void; disabled?: boolean; children: JSX.Element }) {
  return (
    <button type="button" class="icon-btn" aria-label={props.label} title={props.label} disabled={props.disabled} onClick={props.onClick}>
      {props.children}
    </button>
  );
}

function BrowseActions(props: Pick<Props, 'wide' | 'onUploadClick'>) {
  return (
    <>
      <Show when={shareCapabilities().canDownload}>
        <SelectButton />
      </Show>
      <AddPhotosButton compact={!props.wide} onClick={props.onUploadClick} />
    </>
  );
}

function SelectActions(props: Pick<Props, 'wide' | 'onDownloadSelected' | 'onSelectAll' | 'selectingAll'>) {
  const allSelected = () => !sharedLink()?.remainingMonths?.length && selectedCount() === assets().length && assets().length > 0;
  const selectAllLabel = () => (allSelected() ? t().topbar.deselectAll : t().topbar.selectAll);
  function toggleAll() {
    if (allSelected()) clearSelection();
    else if (props.onSelectAll) props.onSelectAll();
    else selectAll();
  }

  return (
    <Show
      when={props.wide}
      fallback={
        <>
          <Show when={shareCapabilities().canDownload && selectedCount() > 0}>
            <IconBtn label={t().topbar.downloadSelected(selectedCount())} onClick={props.onDownloadSelected}>
              <Download size={22} stroke-width={2} />
            </IconBtn>
          </Show>
          <IconBtn label={selectAllLabel()} disabled={props.selectingAll} onClick={toggleAll}>
            <Check size={22} stroke-width={2} class={allSelected() ? 'is-on' : ''} />
          </IconBtn>
        </>
      }
    >
      <Show when={shareCapabilities().canDownload && selectedCount() > 0}>
        <button type="button" class="tb-tbtn" onClick={props.onDownloadSelected}>
          <Download size={18} stroke-width={2} /> {t().topbar.downloadSelected(selectedCount())}
        </button>
      </Show>
      <button type="button" class="tb-tbtn" disabled={props.selectingAll} onClick={toggleAll}>
        <Check size={18} stroke-width={2} /> {selectAllLabel()}
      </button>
    </Show>
  );
}

export default function ShareTopBar(props: Props) {
  const exitSelect = () => {
    clearSelection();
    setIsSelectionMode(false);
  };

  return (
    <header
      class="topbar"
      classList={{ 'is-select': isSelectionMode() }}
      data-wide={props.wide ? '1' : '0'}
      data-collapsed={props.collapsed ? '1' : '0'}
    >
      <div class="topbar-stage">
        <div class="topbar-cube">
          <div
            class="topbar-face topbar-face--album"
            inert={isSelectionMode()}
            aria-hidden={isSelectionMode()}
          >
            <div class="tb-left">
              <AlbumIdentity dateRange={props.dateRange} />
            </div>
            <div class="tb-actions">
              <BrowseActions
                wide={props.wide}
                onUploadClick={props.onUploadClick}
              />
            </div>
          </div>
          <div
            class="topbar-face topbar-face--selection"
            inert={!isSelectionMode()}
            aria-hidden={!isSelectionMode()}
          >
            <div class="tb-left">
              <IconBtn label={t().topbar.cancel} onClick={exitSelect}>
                <X size={22} stroke-width={2} />
              </IconBtn>
              <span class="tb-count">{t().topbar.selected(selectedCount())}</span>
            </div>
            <div class="tb-actions">
              <SelectActions wide={props.wide} onDownloadSelected={props.onDownloadSelected} onSelectAll={props.onSelectAll} selectingAll={props.selectingAll} />
            </div>
          </div>
        </div>
      </div>
    </header>
  );
}
