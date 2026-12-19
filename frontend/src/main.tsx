import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { applyThemeMode, loadThemeMode } from "./store/theme";
import "./index.css";

// Apply persisted theme before first paint to prevent light/dark flash.
applyThemeMode(loadThemeMode());

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
