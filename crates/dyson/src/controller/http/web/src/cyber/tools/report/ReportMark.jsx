import React from 'react';

export function ReportMark({ size = 18 }) {
  return (
    <svg className="tool-mark report-mark" width={size} height={size} viewBox="0 0 24 24" fill="none"
      stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M14 3H6.5A1.5 1.5 0 0 0 5 4.5v15A1.5 1.5 0 0 0 6.5 21h11a1.5 1.5 0 0 0 1.5-1.5V8z"/>
      <path d="M14 3v5h5"/>
      <circle cx="8.6" cy="11.5" r="1" fill="currentColor" stroke="none"/>
      <circle cx="8.6" cy="14.75" r="1" fill="currentColor" stroke="none"/>
      <circle cx="8.6" cy="18" r="1" fill="currentColor" stroke="none"/>
      <path d="M11 11.5h5M11 14.75h3.5M11 18h2"/>
    </svg>
  );
}
