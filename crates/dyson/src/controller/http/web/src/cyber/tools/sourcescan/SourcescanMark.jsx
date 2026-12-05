import React from 'react';

export function SourcescanMark({ size = 18 }) {
  return (
    <svg className="tool-mark sourcescan-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 5.5 3 12l5 6.5M16 5.5l5 6.5-5 6.5"/>
      <path d="M13.5 5 10.5 19"/>
      <path d="M1.5 12h3M19.5 12h3" strokeDasharray="1 2"/>
      <circle cx="12" cy="12" r="1.1" fill="currentColor" stroke="none"/>
    </svg>
  );
}
