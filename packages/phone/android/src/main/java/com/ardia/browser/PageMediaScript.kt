package com.ardia.browser

import android.content.res.AssetManager

object PageMediaScript {
    const val PREFIX = "ardiaMedia:"
    const val ASSET = "ardia-page-media.js"
    private const val TRANSPORT_PLACEHOLDER = "__ARDIA_MEDIA_TRANSPORT__"
    private const val KEEPS_PLAYING_PLACEHOLDER = "__ARDIA_MEDIA_KEEPS_PLAYING__"
    private const val PAUSED_HOLD_PLACEHOLDER = "__ARDIA_MEDIA_PAUSED_HOLD_MS__"
    private const val PAUSED_HOLD_MS = 600_000

    val transport: String = """
(() => {
  if (Object.prototype.hasOwnProperty.call(window, "__ardiaMediaBridge") || typeof ardiaPage === "undefined") return null;
  const bridge = ardiaPage;
  if (!bridge || typeof bridge.postMessage !== "function" || typeof bridge.addEventListener !== "function") return null;
  const post = bridge.postMessage.bind(bridge);
  const listenTo = bridge.addEventListener.bind(bridge);
  const stringify = JSON.stringify;
  const parse = JSON.parse;
  const prefix = "$PREFIX";
  Object.defineProperty(window, "__ardiaMediaBridge", { value: true, configurable: false, enumerable: false, writable: false });
  return {
    post: (body) => post(prefix + stringify(body)),
    listen: (command) => listenTo("message", (event) => {
      const data = event && typeof event.data === "string" ? event.data : "";
      if (!data.startsWith(prefix)) return;
      let order = null;
      try { order = parse(data.slice(prefix.length)); } catch (_) { return; }
      if (order && typeof order === "object") command(order.token, order.name, order.seconds, 0, 0);
    }),
  };
})()
""".trim()

    fun source(core: String): String? {
        if (!core.contains(TRANSPORT_PLACEHOLDER)) return null
        return core
            .replace(TRANSPORT_PLACEHOLDER, transport)
            .replace(KEEPS_PLAYING_PLACEHOLDER, "false")
            .replace(PAUSED_HOLD_PLACEHOLDER, PAUSED_HOLD_MS.toString())
    }

    @Volatile
    private var loaded: String? = null

    fun load(assets: AssetManager): String? {
        loaded?.let { return it }
        val core = runCatching { assets.open(ASSET).bufferedReader().use { it.readText() } }.getOrNull() ?: return null
        return source(core)?.also { loaded = it }
    }
}
