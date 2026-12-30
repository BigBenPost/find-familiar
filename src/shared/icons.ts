const SVG_NS = 'http://www.w3.org/2000/svg';

export type IconName = 'spark' | 'grid' | 'sliders' | 'refresh' | 'close';

export function createIcon(name: IconName): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('class', 'svg-ico');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('aria-hidden', 'true');

  const add = (tag: string, attrs: Record<string, string>) => {
    const el = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) {
      el.setAttribute(k, v);
    }
    svg.append(el);
  };

  switch (name) {
    case 'spark':
      add('path', { d: 'M8 1.5L9.8 6.2L14.5 8L9.8 9.8L8 14.5L6.2 9.8L1.5 8L6.2 6.2Z' });
      break;
    case 'grid':
      add('rect', { x: '2', y: '2', width: '4.5', height: '4.5', rx: '1' });
      add('rect', { x: '9.5', y: '2', width: '4.5', height: '4.5', rx: '1' });
      add('rect', { x: '2', y: '9.5', width: '4.5', height: '4.5', rx: '1' });
      add('rect', { x: '9.5', y: '9.5', width: '4.5', height: '4.5', rx: '1' });
      break;
    case 'sliders':
      add('path', { d: 'M2.5 4.5h11M2.5 8h11M2.5 11.5h11' });
      add('circle', { cx: '5.5', cy: '4.5', r: '1.4', fill: 'currentColor' });
      add('circle', { cx: '10.5', cy: '8', r: '1.4', fill: 'currentColor' });
      add('circle', { cx: '6.5', cy: '11.5', r: '1.4', fill: 'currentColor' });
      break;
    case 'refresh':
      add('path', { d: 'M13 8a5 5 0 1 1-1.3-3.4' });
      add('path', { d: 'M13 2.5v2.8h-2.8' });
      break;
    case 'close':
      add('path', { d: 'M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6' });
      break;
  }

  return svg;
}
