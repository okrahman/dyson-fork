// xterm.js, its stylesheet and its addons, loaded lazily only when the
// terminal view opens so neither ordinary Dyson nor non-terminal Cyber pages
// pay for xterm.js on first paint.
import '@xterm/xterm/css/xterm.css';
export { Terminal } from '@xterm/xterm';
export { FitAddon } from '@xterm/addon-fit';
export { WebLinksAddon } from '@xterm/addon-web-links';
