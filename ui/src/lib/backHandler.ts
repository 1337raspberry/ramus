import { useEffect } from "react";

type BackHandler = () => boolean;

const stack: BackHandler[] = [];

export function pushBackHandler(fn: BackHandler): () => void {
  stack.push(fn);
  return () => {
    const i = stack.indexOf(fn);
    if (i >= 0) stack.splice(i, 1);
  };
}

export function handleAndroidBack(): boolean {
  for (let i = stack.length - 1; i >= 0; i--) {
    if (stack[i]()) return true;
  }
  return false;
}

/** Hardware back runs `onBack` (and is consumed) while the caller is mounted. */
export function useBackHandler(onBack: () => void) {
  useEffect(
    () =>
      pushBackHandler(() => {
        onBack();
        return true;
      }),
    [onBack],
  );
}
