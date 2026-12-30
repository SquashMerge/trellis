declare module 'app/state/track' {
  export function track(name: string): string;
}
declare module 'not-installed' { export function ni(): number; }
declare module 'star-only' { export function star(): number; }
declare module 'logo.svg' { export function sv(): number; }
declare module 'twice' { export function twice(): number; }
declare module 'app/extra' { export function real(): number; export function onlyBlock(): number; }
declare module '*.svg' { export function svg(): string; export function sv(): string; }
declare module 'ui-kit/jsx-runtime' { export namespace JSX { interface IntrinsicElements { [name: string]: unknown } } }
