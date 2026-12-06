const COLLARS = ['#E89AA5', '#E8A878', '#8EB8DF', '#88BA8E', '#B49EDD', '#E596AE'];

/**
 * 64px 三态伴侣猫插画：
 * - 0%: 休息中（睡觉猫 + Zzz）
 * - 1-99%: 推进中（专注神情 + 笔记星标）
 * - 100%: 已完成（欢呼猫 + 右上角 #3F9A6E 完成徽章）
 */
export function CatMascot({ progress = 0, tone = 0 }: { progress?: number; tone?: number }) {
  const collar = COLLARS[tone % COLLARS.length];
  const state = progress >= 100 ? 'done' : progress > 0 ? 'focus' : 'sleep';
  const label = state === 'done'
    ? '已完成欢呼小猫（100%）'
    : state === 'focus'
      ? `专注推进小猫（${progress}%）`
      : '休息中小猫（0%）';

  return (
    <svg viewBox="0 0 80 80" className="size-16 shrink-0" role="img" aria-label={label}>
      {/* Ears */}
      <path d="M22 30 L20 13 L35 23 Z" fill="#FFF8EC" stroke="#DFCBB0" strokeWidth="1.6" strokeLinejoin="round" />
      <path d="M58 30 L60 13 L45 23 Z" fill="#FFF8EC" stroke="#DFCBB0" strokeWidth="1.6" strokeLinejoin="round" />
      <path d="M25 27 L24 18 L32 24 Z" fill="#F4B6C0" />
      <path d="M55 27 L56 18 L48 24 Z" fill="#F4B6C0" />

      {/* Curled tail */}
      {state === 'sleep' ? (
        <path d="M56 62 Q70 60 66 49 Q63 44 56 48" fill="none" stroke="#E7D4BA" strokeWidth="6" strokeLinecap="round" />
      ) : (
        <path d="M56 60 Q69 55 67 42 Q65 36 60 39" fill="none" stroke="#E7D4BA" strokeWidth="6" strokeLinecap="round" />
      )}

      {/* Body */}
      <ellipse cx="40" cy="59" rx="19" ry="13" fill="#FFF9EF" stroke="#DFCBB0" strokeWidth="1.6" />

      {/* Collar ribbon */}
      <path d="M26 49 Q40 54 54 49" fill="none" stroke={collar} strokeWidth="4" strokeLinecap="round" />
      <circle cx="40" cy="52" r="3" fill="#FFC93C" stroke="#DFCBB0" strokeWidth="1" />

      {/* Head */}
      <ellipse cx="40" cy="36" rx="20" ry="17" fill="#FFFDF7" stroke="#DFCBB0" strokeWidth="1.6" />

      {/* Eyes per state */}
      {state === 'sleep' && (
        <>
          <path d="M28 36 Q32 39 36 36" fill="none" stroke="#5F5248" strokeWidth="1.9" strokeLinecap="round" />
          <path d="M44 36 Q48 39 52 36" fill="none" stroke="#5F5248" strokeWidth="1.9" strokeLinecap="round" />
          <text x="61" y="21" fontSize="8" fontWeight="700" fill="#8F897E">z</text>
          <text x="66" y="15" fontSize="10" fontWeight="700" fill="#8F897E">Z</text>
        </>
      )}
      {state === 'focus' && (
        <>
          <circle cx="32" cy="35" r="2.7" fill="#4A3D35" />
          <circle cx="48" cy="35" r="2.7" fill="#4A3D35" />
          <circle cx="33" cy="34" r="0.9" fill="#FFFFFF" />
          <circle cx="49" cy="34" r="0.9" fill="#FFFFFF" />
          {/* Tiny focused desk card & star */}
          <rect x="27" y="61" width="26" height="9" rx="3" fill="#FFF4D1" stroke="#E6D2A2" strokeWidth="1.2" />
          <circle cx="31" cy="61" r="2.6" fill="#FFFDF7" stroke="#DFCBB0" strokeWidth="1.2" />
          <circle cx="49" cy="61" r="2.6" fill="#FFFDF7" stroke="#DFCBB0" strokeWidth="1.2" />
        </>
      )}
      {state === 'done' && (
        <>
          <path d="M28 36 Q32 31 36 36" fill="none" stroke="#5F5248" strokeWidth="2.1" strokeLinecap="round" />
          <path d="M44 36 Q48 31 52 36" fill="none" stroke="#5F5248" strokeWidth="2.1" strokeLinecap="round" />
          {/* Cheering paws */}
          <ellipse cx="22" cy="53" rx="4" ry="3.2" transform="rotate(-25 22 53)" fill="#FFF9EF" stroke="#DFCBB0" strokeWidth="1.4" />
          <ellipse cx="58" cy="53" rx="4" ry="3.2" transform="rotate(25 58 53)" fill="#FFF9EF" stroke="#DFCBB0" strokeWidth="1.4" />
        </>
      )}

      {/* Cheeks, nose, mouth */}
      <ellipse cx="26" cy="40" rx="3.8" ry="2.2" fill="#F7C3C9" opacity="0.85" />
      <ellipse cx="54" cy="40" rx="3.8" ry="2.2" fill="#F7C3C9" opacity="0.85" />
      <path d="M38.5 39.5 L41.5 39.5 L40 41.3 Z" fill="#E08E96" />
      <path d="M40 41.3 Q37.5 44 35.5 42 M40 41.3 Q42.5 44 44.5 42" fill="none" stroke="#5F5248" strokeWidth="1.4" strokeLinecap="round" />

      {/* Whiskers */}
      <path d="M22 38 L15 36.5 M22 41 L15 42 M58 38 L65 36.5 M58 41 L65 42" stroke="#D5C2A7" strokeWidth="1.2" strokeLinecap="round" />

      {/* Completion badge */}
      {state === 'done' && (
        <g>
          <circle cx="67" cy="13" r="9" fill="var(--color-done)" stroke="#FFFFFF" strokeWidth="1.8" />
          <path d="M62.8 13.2 L65.8 16.2 L71.4 10.4" fill="none" stroke="#FFFFFF" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" />
        </g>
      )}
    </svg>
  );
}
