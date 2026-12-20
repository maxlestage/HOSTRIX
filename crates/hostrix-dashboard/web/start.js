// Loads the WebAssembly of the dashboard, then hides the waiting text once
// the first frame is drawn.
import init from "./hostrix_dashboard.js";

const loading = document.getElementById("loading");
init().then(
  () => requestAnimationFrame(() => loading && loading.remove()),
  () => { if (loading) loading.textContent = "The dashboard cannot start in this browser."; },
);
