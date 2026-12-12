import React from 'react';

export function ApiTestMark({ size = 18 }) {
  return (
    <svg className="tool-mark apitest-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M7.5 4C5.5 4 5 5 5 7v2.2c0 1.4-.7 2.4-2 2.8 1.3.4 2 1.4 2 2.8V17c0 2 .5 3 2.5 3"/>
      <path d="M16.5 4c2 0 2.5 1 2.5 3v2.2c0 1.4.7 2.4 2 2.8-1.3.4-2 1.4-2 2.8V17c0 2-.5 3-2.5 3"/>
      <path d="m9 12.2 2.1 2.1L15 10"/>
    </svg>
  );
}
