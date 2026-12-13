/** Allow only one read per view at a time; never deliver after it closes. */
export function createLogReadSession<T>(
  read: () => Promise<T>,
  onResult: (result: T) => void,
  onError: (error: unknown) => void,
) {
  let disposed = false;
  let pending = false;

  return {
    async refresh() {
      if (disposed || pending) return;
      pending = true;
      try {
        const result = await read();
        if (!disposed) onResult(result);
      } catch (error) {
        if (!disposed) onError(error);
      } finally {
        pending = false;
      }
    },
    dispose() {
      disposed = true;
    },
  };
}
