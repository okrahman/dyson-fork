import React from 'react';

export function ImagescanMark({ size = 18 }) {
  return (
    <svg className="tool-mark imagescan-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 8.5 10 5l7 3.5-7 3.5z"/>
      <path d="M3 12.5 10 16l3-1.5M3 16.5 10 20l2.5-1.25"/>
      <circle cx="17" cy="15.5" r="3"/>
      <path d="m19.2 17.7 2.3 2.3"/>
    </svg>
  );
}
