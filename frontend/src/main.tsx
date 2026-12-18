import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import '@astryxdesign/core/reset.css'
import '@astryxdesign/core/astryx.css'
// The theme is built from neutral, which keeps its font files apart.
import '@astryxdesign/theme-neutral/fonts.css'
import { Reader } from './Reader'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Reader />
  </StrictMode>,
)
