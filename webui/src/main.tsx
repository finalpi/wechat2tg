import React from 'react'
import ReactDOM from 'react-dom/client'
import App from './app'
import {I18nProvider} from './lib/i18n'
import {initMotionSystem} from './lib/motion'
import './index.css'

initMotionSystem()

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <I18nProvider>
      <App />
    </I18nProvider>
  </React.StrictMode>,
)
