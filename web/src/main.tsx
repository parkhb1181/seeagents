import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './index.css';
import App from './App';
import './components/a11y.css';
import './screens/phone.css';
import { bootstrapAuth } from './lib/auth';
import { selectNotificationHost } from './lib/phone';

selectNotificationHost();

void bootstrapAuth().finally(() => {
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
});
