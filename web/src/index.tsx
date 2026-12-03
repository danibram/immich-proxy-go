import { Route, Router } from '@solidjs/router';
import { render } from 'solid-js/web';
import '@fontsource/geist-sans/400.css';
import '@fontsource/geist-sans/500.css';
import '@fontsource/geist-sans/600.css';
import '@fontsource/bricolage-grotesque/500.css';
import '@fontsource/bricolage-grotesque/600.css';
import '@fontsource/bricolage-grotesque/700.css';
import { initAnalytics } from './analytics';
import App from './App';
import './index.css';
import HomePage from './pages/HomePage';
import SharePage from './pages/SharePage';

const root = document.getElementById('root');

if (import.meta.hot) {
  import.meta.hot.accept(() => window.location.reload());
}

initAnalytics();

render(
  () => (
    <Router root={App} base={import.meta.env.BASE_URL}>
      <Route path="/" component={HomePage} />
      <Route path="/share/:key/*" component={SharePage} />
      <Route path="/s/:key/*" component={SharePage} />
    </Router>
  ),
  root!
);
