import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

// Placeholder recording pill; it is driven by pipeline events in a later subtask.
function Overlay() {
  return null;
}

const root = document.getElementById("root");
if (!root) throw new Error("#root element missing from overlay.html");

createRoot(root).render(
  <StrictMode>
    <Overlay />
  </StrictMode>,
);
