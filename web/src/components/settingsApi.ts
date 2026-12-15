/** JSON request to the settings API; throws the server's error text on failure. */
export async function settingsCall<T>(url: string, method = "GET", body?: unknown): Promise<T> {
  const res = await fetch(url, {
    method,
    headers: body === undefined ? undefined : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    // not JSON
  }
  if (!res.ok) {
    const err = (data as { error?: string } | null)?.error;
    throw new Error(err || text || `HTTP ${res.status}`);
  }
  return data as T;
}

export const settingsUrl = (deviceId: string, path: string) =>
  `/api/devices/${encodeURIComponent(deviceId)}/settings/${path}`;
