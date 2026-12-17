export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (url.pathname === "/latest.json" || url.pathname === "/changelog.json") {
      const assetReq = new Request(new URL(url.pathname, url.origin), request);
      const res = await env.ASSETS.fetch(assetReq);
      const headers = new Headers(res.headers);
      headers.set("Content-Type", "application/json; charset=utf-8");
      headers.set("Cache-Control", "no-cache, no-store, must-revalidate");
      headers.set("Access-Control-Allow-Origin", "*");
      return new Response(res.body, { status: res.status, headers });
    }

    if (url.pathname === "/download/AtomicVoiceSetup.exe") {
      const manifestRes = await env.ASSETS.fetch(new Request(new URL("/latest.json", url.origin)));
      if (!manifestRes.ok) {
        return new Response("Release manifest not found", { status: 404 });
      }
      const manifest = await manifestRes.json();
      const chunks = Array.isArray(manifest.chunks) ? manifest.chunks : [];
      if (chunks.length === 0) {
        return new Response("No installer chunks available", { status: 404 });
      }

      const headers = new Headers({
        "Content-Type": "application/octet-stream",
        "Content-Disposition": 'attachment; filename="AtomicVoiceSetup.exe"',
        "Cache-Control": "no-cache, no-store, must-revalidate",
        "Access-Control-Allow-Origin": "*",
      });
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

    return env.ASSETS.fetch(request);
  },
};
