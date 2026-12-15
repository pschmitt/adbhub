/**
 * Where dialogs and menus are portalled: the fullscreen element while
 * something is fullscreen (only its subtree is drawn then), else <body>.
 */
export const portalRoot = (): Element => document.fullscreenElement ?? document.body;
