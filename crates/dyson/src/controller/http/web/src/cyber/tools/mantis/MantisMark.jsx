import React from 'react';

export function MantisMark({ size = 18 }) {
  return (
    <svg className="tool-mark mantis-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8.5 3.5 10.5 7M15.5 3.5 13.5 7"/>
      <path d="M6.5 8h11L12 16z"/>
      <circle cx="9.3" cy="9.9" r="1.1" fill="currentColor" stroke="none"/>
      <circle cx="14.7" cy="9.9" r="1.1" fill="currentColor" stroke="none"/>
      <path d="M8.5 13.5 5 15.5l1.5 4M15.5 13.5l3.5 2-1.5 4"/>
    </svg>
  );
}
