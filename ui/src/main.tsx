import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { extractTokenFromLocation } from "./api/client";
import { App } from "./App";
import "./styles/global.scss";

extractTokenFromLocation();

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
