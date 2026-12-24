const MANIFEST_TTL_MS = 30_000;
const CHUNK_RE = /^[a-zA-Z0-9._-]+$/;

let cachedManifest = null;
let cachedManifestAt = 0;

function securityHeaders(kind) {
  const h = new Headers({
    "Strict-Transport-Security": "max-age=63072000; includeSubDomains; preload",
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "DENY",
    "Referrer-Policy": "no-referrer",
    "Permissions-Policy": "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Resource-Policy": kind === "api" || kind === "download" ? "cross-origin" : "same-origin",
  });
  if (kind === "html") {
    h.set(
      "Content-Security-Policy",
      "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; font-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; upgrade-insecure-requests"
    );
  }
  return h;
}

function applySecurity(res, kind, cacheControl, etag, isWorkersDev) {
  const headers = new Headers(res.headers);
  const sec = securityHeaders(kind);
  sec.forEach((v, k) => headers.set(k, v));
  if (cacheControl) headers.set("Cache-Control", cacheControl);
  if (etag) headers.set("ETag", etag);
  if (kind === "api") {
    headers.set("Access-Control-Allow-Origin", "*");
  }
  if (isWorkersDev) {
    headers.set("X-Robots-Tag", "noindex, nofollow");
  }
  return headers;
}

async function getManifest(env, origin, bypassCache = false) {
  const now = Date.now();
  if (!bypassCache && cachedManifest && now - cachedManifestAt < MANIFEST_TTL_MS) {
    return cachedManifest;
  }
  const res = await env.ASSETS.fetch(new Request(new URL("/latest.json", origin)));
  if (!res.ok) return null;
  const manifest = await res.json();
  cachedManifest = manifest;
  cachedManifestAt = now;
  return manifest;
}

export default {
  async fetch(request, env) {
    if (request.method !== "GET" && request.method !== "HEAD") {
      const headers = securityHeaders("api");
      headers.set("Allow", "GET, HEAD");
      return new Response("Method Not Allowed", { status: 405, headers });
    }

    const url = new URL(request.url);
    const isWorkersDev = url.hostname.endsWith(".workers.dev");

    // Block direct public access to raw internal chunks
    if (url.pathname.startsWith("/chunks/") || url.pathname.startsWith("/websetup/")) {
      return new Response("Not Found", { status: 404, headers: securityHeaders("api") });
    }

    if (url.pathname === "/latest.json" || url.pathname === "/changelog.json") {
      const bypass = url.searchParams.has("t") || url.searchParams.has("v");
      const assetReq = new Request(new URL(url.pathname, url.origin), { method: request.method });
      const res = await env.ASSETS.fetch(assetReq);
      let etag = null;
      if (url.pathname === "/latest.json" && res.ok) {
        const m = await getManifest(env, url.origin, bypass);
        if (m && typeof m.sha256 === "string" && m.sha256) {
          etag = `"${m.sha256}"`;
          if (!bypass && request.headers.get("If-None-Match") === etag) {
            return new Response(null, {
              status: 304,
              headers: applySecurity(res, "api", "no-store, max-age=0", etag, isWorkersDev),
            });
          }
        }
      }
      const headers = applySecurity(res, "api", "no-store, max-age=0", etag, isWorkersDev);
      headers.set("Content-Type", "application/json; charset=utf-8");
      return new Response(request.method === "HEAD" ? null : res.body, { status: res.status, headers });
    }

    if (url.pathname === "/download/AtomicVoiceSetup.exe") {
      const bypass = url.searchParams.has("t") || url.searchParams.has("v");
      const manifest = await getManifest(env, url.origin, bypass);
      if (!manifest) {
        return new Response("Release manifest not found", { status: 404, headers: securityHeaders("download") });
      }
      const chunks = Array.isArray(manifest.chunks) ? manifest.chunks : [];
      if (chunks.length === 0 || !chunks.every((c) => typeof c === "string" && CHUNK_RE.test(c))) {
        return new Response("No valid installer chunks available", { status: 404, headers: securityHeaders("download") });
      }

      const etag = typeof manifest.sha256 === "string" && manifest.sha256 ? `"${manifest.sha256}"` : null;
      const headers = securityHeaders("download");
      headers.set("Content-Type", "application/octet-stream");
      headers.set("Content-Disposition", 'attachment; filename="AtomicVoiceSetup.exe"');
      headers.set("Cache-Control", "public, max-age=60, s-maxage=300");
      headers.set("Access-Control-Allow-Origin", "*");
      headers.set("Accept-Ranges", "none");
      if (etag) {
        headers.set("ETag", etag);
        if (request.headers.get("If-None-Match") === etag) {
          return new Response(null, { status: 304, headers });
        }
      }
      if (typeof manifest.size === "number" && manifest.size > 0) {
        headers.set("Content-Length", String(manifest.size));
      }

      if (request.method === "HEAD") {
        return new Response(null, { status: 200, headers });
      }

      const stream = new ReadableStream({
        async start(controller) {
          try {
            for (const name of chunks) {
              const partRes = await env.ASSETS.fetch(new Request(new URL(`/chunks/${name}`, url.origin)));
              if (!partRes.ok || !partRes.body) {
                throw new Error(`Missing chunk: ${name}`);
              }
              const reader = partRes.body.getReader();
              while (true) {
                const { done, value } = await reader.read();
                if (done) break;
                controller.enqueue(value);
              }
            }
            controller.close();
          } catch (err) {
            controller.error(err);
          }
        },
      });

      return new Response(stream, { status: 200, headers });
    }

    if (url.pathname === "/download/AtomicVoiceWebSetup.exe") {
      // The small web installer is one static file (under 1 MB), uploaded with each site deploy.
      const res = await env.ASSETS.fetch(new Request(new URL("/websetup/AtomicVoiceWebSetup.exe", url.origin), { method: request.method }));
      if (!res.ok) {
        return new Response("Web installer not found", { status: 404, headers: securityHeaders("download") });
      }
      const headers = securityHeaders("download");
      headers.set("Content-Type", "application/octet-stream");
      headers.set("Content-Disposition", 'attachment; filename="AtomicVoiceWebSetup.exe"');
      headers.set("Cache-Control", "public, max-age=300, s-maxage=3600");
      headers.set("Access-Control-Allow-Origin", "*");
      const len = res.headers.get("Content-Length");
      if (len) headers.set("Content-Length", len);
      return new Response(request.method === "HEAD" ? null : res.body, { status: 200, headers });
    }

    const res = await env.ASSETS.fetch(request);
    const isHtml = url.pathname === "/" || url.pathname.endsWith(".html") || url.pathname === "/changelog" || url.pathname === "/privacy";
    const isStatic = url.pathname === "/app.js" || url.pathname === "/styles.css";
    const kind = isHtml ? "html" : "static";
    const cache = isHtml
      ? "public, max-age=60, s-maxage=300"
      : isStatic
      ? "public, max-age=3600, s-maxage=86400"
      : "public, max-age=300, s-maxage=600";
    const headers = applySecurity(res, kind, cache, null, isWorkersDev);
    return new Response(request.method === "HEAD" ? null : res.body, { status: res.status, headers });
  },
};
