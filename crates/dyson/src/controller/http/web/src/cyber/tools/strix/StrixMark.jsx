import React from 'react';
import strixLogo from './strix-logo.png';

export function StrixMark({ size = 18 }) {
  return <span className="tool-mark strix-mark" aria-hidden="true"
    style={{ width: size, height: size, WebkitMaskImage: `url("${strixLogo}")`, maskImage: `url("${strixLogo}")` }}/>;
}
