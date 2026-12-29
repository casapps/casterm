if ("serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    navigator.serviceWorker
      .register(new URL("service-worker.js", document.baseURI))
      .catch(() => {});
  });
}

const terminal = document.querySelector("[data-instance]");
if (terminal) {
  const output = terminal.querySelector(".terminal-output");
  const input = terminal.querySelector(".terminal-input");
  const status = terminal.querySelector(".connection-status");
  const name = terminal.dataset.instance;
  const decoder = new TextDecoder();
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  const socketUrl = new URL("ws", document.baseURI);
  socketUrl.protocol = scheme;
  socketUrl.searchParams.set("instance", name);
  const socket = new WebSocket(socketUrl);
  socket.binaryType = "arraybuffer";

  socket.addEventListener("open", () => {
    status.textContent = "Connected";
    input.disabled = false;
    input.focus();
    resize();
    window.addEventListener("resize", resize);
  });
  socket.addEventListener("close", () => {
    status.textContent = "Disconnected";
    input.disabled = true;
  });
  socket.addEventListener("error", () => {
    status.textContent = "Connection error";
  });
  socket.addEventListener("message", (event) => {
    if (typeof event.data !== "string") {
      output.textContent += decoder.decode(event.data, { stream: true });
      output.scrollTop = output.scrollHeight;
    }
  });

  input.disabled = true;
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.shiftKey) return;
    event.preventDefault();
    if (socket.readyState !== WebSocket.OPEN) return;
    socket.send(new TextEncoder().encode(`${input.value}\r`));
    input.value = "";
  });

  function resize() {
    if (socket.readyState !== WebSocket.OPEN) return;
    const cols = Math.max(1, Math.min(500, Math.floor(output.clientWidth / 8.2)));
    const rows = Math.max(1, Math.min(300, Math.floor(output.clientHeight / 18)));
    socket.send(JSON.stringify({ type: "resize", cols, rows }));
  }
}
