import { mount } from 'svelte'
// Inter is bundled with the UI (no font CDN; CSP font-src 'self').
import '@fontsource-variable/inter'
import './app.css'
import App from './App.svelte'

const target = document.getElementById('app')
if (!target) {
  throw new Error('missing #app mount point')
}

export default mount(App, { target })
