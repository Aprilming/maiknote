/** 亮色 / 暗色主题下左侧笔记侧边栏的预设底色（设置页与侧边栏快捷色板共用） */
export const SIDEBAR_LIGHT_PRESETS = [
  '#ffffff',
  '#f5f6f8',
  '#faf6f0',
  '#eef5ff',
  '#eef7f2',
  '#f6f1fb',
] as const

export const SIDEBAR_DARK_PRESETS = [
  '#1e1e20',
  '#25262b',
  '#1c222d',
  '#1b2622',
  '#261f2c',
  '#29231d',
] as const

export function isCustomSidebarColor(value: string, presets: readonly string[]): boolean {
  if (!value) return false
  return !presets.some(c => c.toLowerCase() === value.toLowerCase())
}
