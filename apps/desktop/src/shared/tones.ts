export type TaskTone = {
  index: number;
  bg: string;
  edge: string;
  text: string;
  bgVar: string;
  edgeVar: string;
  textVar: string;
};

export const TASK_TONES: readonly TaskTone[] = [
  { index: 0, bg: '#FFFBF0', edge: '#F1E6C8', text: '#7A6230', bgVar: 'var(--tone-0-bg)', edgeVar: 'var(--tone-0-edge)', textVar: 'var(--tone-0-text)' }, // 奶油
  { index: 1, bg: '#EEF5FF', edge: '#D3E3F8', text: '#355C80', bgVar: 'var(--tone-1-bg)', edgeVar: 'var(--tone-1-edge)', textVar: 'var(--tone-1-text)' }, // 天空
  { index: 2, bg: '#FFF1EB', edge: '#F5D9CC', text: '#8A4F3B', bgVar: 'var(--tone-2-bg)', edgeVar: 'var(--tone-2-edge)', textVar: 'var(--tone-2-text)' }, // 蜜桃
  { index: 3, bg: '#EFF7EE', edge: '#D2E8D0', text: '#3F6B45', bgVar: 'var(--tone-3-bg)', edgeVar: 'var(--tone-3-edge)', textVar: 'var(--tone-3-text)' }, // 薄荷
  { index: 4, bg: '#F5F0FF', edge: '#E1D6F5', text: '#5B4A85', bgVar: 'var(--tone-4-bg)', edgeVar: 'var(--tone-4-edge)', textVar: 'var(--tone-4-text)' }, // 丁香
  { index: 5, bg: '#FFF0F4', edge: '#F4D3DE', text: '#8A3F5A', bgVar: 'var(--tone-5-bg)', edgeVar: 'var(--tone-5-edge)', textVar: 'var(--tone-5-text)' }, // 玫瑰
];

export function toneIndex(id: string): number {
  let hash = 0;
  for (let i = 0; i < id.length; i += 1) {
    hash = (hash * 31 + id.charCodeAt(i)) >>> 0;
  }
  return hash % TASK_TONES.length;
}

export function toneOf(id: string): TaskTone {
  return TASK_TONES[toneIndex(id)];
}
