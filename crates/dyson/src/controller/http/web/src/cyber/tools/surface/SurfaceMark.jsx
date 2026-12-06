import React from 'react';

export function SurfaceMark({ size = 18 }) {
  return (
    <svg className="tool-mark surface-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4.5 13.5c-1-4.2 2-8.5 7-9 4.6-.5 8.4 2.6 8 6.8-.4 4.6-4.2 8.7-8.8 8.7-3 0-5.5-2.6-6.2-6.5z"/>
      <path d="M8 13c-.4-2.6 1.5-5 4.3-5.1 2.6-.1 4.4 1.8 4.1 4.2-.3 2.5-2.4 4.4-4.8 4.3C9.8 16.3 8.3 15 8 13z"/>
      <circle cx="12.2" cy="12.1" r="1.3" fill="currentColor" stroke="none"/>
      <path d="M19.5 4.5 21 3"/>
    </svg>
  );
}
