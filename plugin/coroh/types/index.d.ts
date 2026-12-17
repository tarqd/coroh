export type ChatLine = { who: string; text: string }

declare module 'claude-code' {
  interface PluginState {
    'coroh-probe': { chat: ChatLine[] }
  }
}
