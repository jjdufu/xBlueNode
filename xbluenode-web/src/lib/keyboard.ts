/**
 * Shared keyboard & IME composition guards so Enter-to-submit handlers
 * never fire while a CJK/IME composition session is confirming candidates.
 */
export interface KeyboardEventLike {
  readonly key: string;
  readonly shiftKey?: boolean;
  readonly ctrlKey?: boolean;
  readonly metaKey?: boolean;
  readonly altKey?: boolean;
  readonly isComposing?: boolean;
  readonly keyCode?: number;
  readonly nativeEvent?: {
    readonly isComposing?: boolean;
    readonly keyCode?: number;
  };
}

export function isImeComposing(ev: KeyboardEventLike): boolean {
  if (ev.isComposing || ev.nativeEvent?.isComposing) {
    return true;
  }
  const code = ev.nativeEvent?.keyCode ?? ev.keyCode;
  return code === 229 || ev.key === "Process";
}

export function isEnterSubmit(
  ev: KeyboardEventLike,
  options?: { readonly allowShift?: boolean; readonly requireMod?: boolean }
): boolean {
  if (ev.key !== "Enter" || isImeComposing(ev)) {
    return false;
  }
  if (options?.requireMod) {
    return Boolean(ev.metaKey || ev.ctrlKey);
  }
  if (!options?.allowShift && ev.shiftKey) {
    return false;
  }
  return true;
}
