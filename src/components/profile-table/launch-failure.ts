interface ProfileLaunchRuntime {
  isRunning: boolean;
  isLaunching: boolean;
  isStopping: boolean;
}

/** Show the last failure only while its profile is idle, never over live state. */
export function visibleProfileLaunchFailure(
  error: string | undefined,
  { isRunning, isLaunching, isStopping }: ProfileLaunchRuntime,
): string | null {
  return error && !isRunning && !isLaunching && !isStopping ? error : null;
}
