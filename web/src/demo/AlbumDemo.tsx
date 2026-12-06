import { createSignal, For, onCleanup, Show } from 'solid-js';
import { t } from '~/i18n';
import { ShareExperience } from '~/pages/SharePage';
import { DemoShareContext } from './context';
import { createDemoShare, demoModes, demoPassword, type DemoMode } from './share';

function DemoAlbum(props: { mode: DemoMode }) {
  const session = new AbortController();
  const share = createDemoShare(props.mode, session.signal);
  onCleanup(() => session.abort());
  return (
    <DemoShareContext.Provider value={share}>
      <ShareExperience />
    </DemoShareContext.Provider>
  );
}

export default function AlbumDemo() {
  const [mode, setMode] = createSignal<DemoMode>('browse');
  const copy = () => t().home.demo;
  const hint = () => {
    const activeMode = mode();
    return activeMode === 'locked'
      ? <>{copy().passwordHint} <code>{demoPassword}</code></>
      : copy().hints[activeMode];
  };

  return (
    <section class="landing-demo" id="demo" aria-labelledby="demo-title">
      <div class="landing-wrap">
        <h2 class="landing-sec-title" id="demo-title">{copy().title}</h2>
        <div class="landing-demo-panel">
          <div class="landing-demo-controls" role="group" aria-label={copy().modeLabel}>
            <For each={demoModes}>
              {(item) => (
                <button type="button" aria-pressed={mode() === item} aria-controls="demo-album"
                  onClick={() => setMode(item)}>
                  {copy().modes[item]}
                </button>
              )}
            </For>
          </div>
          <div class="landing-demo-hint" aria-live="polite">
            <Show when={mode() === 'upload' || mode() === 'empty'}>
              <p class="landing-demo-upload-notice">
                <strong>{copy().uploadNotice}</strong> {copy().uploadPrivacy}
              </p>
            </Show>
            {hint()}
          </div>
          <div class="landing-demo-frame app-share ph-no-capture" id="demo-album">
            <Show when={mode()} keyed>
              {(activeMode) => <DemoAlbum mode={activeMode} />}
            </Show>
          </div>
        </div>
      </div>
    </section>
  );
}
