// Loads the WebAssembly of the dashboard, then hides the waiting text once
// the first frame is drawn.
import init from "./hostrix_dashboard.js";

const loading = document.getElementById("loading");
init().then(
  () => requestAnimationFrame(() => loading && loading.remove()),
  () => { if (loading) loading.textContent = "The dashboard cannot start in this browser."; },
);

// Installed (added to the home screen), the dashboard opens without the
// network: sw.js keeps its files, not what the API answers.
if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("sw.js").catch(() => {});
  // A notification was touched: the page it asks for (src/notify.rs).
  navigator.serviceWorker.addEventListener("message", (event) => {
    if (typeof event.data?.open === "string") location.hash = `open=${event.data.open}`;
  });
}
