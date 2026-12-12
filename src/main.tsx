import React from 'react'
import ReactDOM from 'react-dom/client'
import App from './App'
import { installRustDesktopBridge } from './lib/rustDesktop'
import './styles/tokens.css'
import './styles/themes.css'

installRustDesktopBridge()

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
)
