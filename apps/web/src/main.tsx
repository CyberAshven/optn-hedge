import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './styles.css';

const rootElement = document.getElementById('root')!;

const LOCKDOWN_HINT =
  'This browser has WebAssembly turned off, which OPTN Hedge needs for Bitcoin Cash signatures. ' +
  'On an iPhone or iPad this usually means Lockdown Mode is on: in Safari, open the page settings ' +
  'from the address bar, choose Website Settings and turn Lockdown Mode off for this site, then reload. ' +
  'Any other modern browser works as is.';

/** Plain-DOM fallback: the app could not start, so React may not be usable. */
function showStartupError(message: string): void {
  const box = document.createElement('div');
  box.className = 'startup-error';
  const title = document.createElement('h1');
  title.textContent = 'OPTN Hedge could not start in this browser';
  const body = document.createElement('p');
  body.textContent = message;
  box.append(title, body);
  rootElement.replaceChildren(box);
}

if (typeof WebAssembly === 'undefined') {
  showStartupError(LOCKDOWN_HINT);
} else {
  // Loaded dynamically: the app's crypto modules initialise WebAssembly when
  // they load, and a failure there must show a message, not a blank page.
  import('./App')
    .then(({ App }) => {
      createRoot(rootElement).render(
        <StrictMode>
          <App />
        </StrictMode>,
      );
    })
    .catch((error: unknown) => {
      const detail = error instanceof Error ? error.message : String(error);
      showStartupError(
        `Loading failed: ${detail}. Reload the page; if it keeps failing, try another browser. ` +
          'On an iPhone or iPad with Lockdown Mode on, turn it off for this site in Safari Website Settings.',
      );
    });
}
