let home = 'home';

export function setHomeServer(id: string): void {
  home = id;
}

export function homeServer(): string {
  return home;
}

/** Home keys stay bare ids so state persisted before multi-server keeps matching. */
export function entityKey(server: string, id: number): string {
  return server === home ? `${id}` : `${server}/${id}`;
}

export function parseKey(key: string): { server: string; id: number } {
  const slash = key.lastIndexOf('/');
  if (slash === -1) return { server: home, id: Number(key) };
  return { server: key.slice(0, slash), id: Number(key.slice(slash + 1)) };
}

export const keyOf = (x: { server: string; id: number }) => entityKey(x.server, x.id);

export const withServer = <T extends object>(server: string, x: T): T & { server: string } => ({
  ...x,
  server,
});
