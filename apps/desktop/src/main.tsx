import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { isTauri } from "@tauri-apps/api/core";
import App from "./App";

const root = document.getElementById("root");
if (!root) throw new Error("#root element missing from index.html");

createRoot(root).render(
  <StrictMode>
    {/* False on the plain Vite dev page (no IPC bridge); App shows a notice instead of failing commands. */}
    <App inTauri={isTauri()} />
  </StrictMode>,
);
