import type { UiConfig } from "./api/types";
import { NewRunModal } from "./features/runs/NewRunModal";
import { NewSolveModal } from "./features/solve/NewSolveModal";
import type { useAppActions } from "./useAppActions";

interface StartModalsProps {
  modal: "none" | "run" | "solve";
  config: UiConfig | null;
  actions: ReturnType<typeof useAppActions>;
  onClose: () => void;
}

export function StartModals({ modal, config, actions, onClose }: StartModalsProps) {
  const { submitting } = actions;
  return (
    <>
      <NewRunModal
        open={modal === "run"}
        config={config}
        submitting={submitting}
        onClose={onClose}
        onSubmit={(p) => void actions.startRun(p).then((ok) => ok && onClose())}
      />
      <NewSolveModal
        open={modal === "solve"}
        config={config}
        submitting={submitting}
        onClose={onClose}
        onSubmit={(p) => void actions.startSolve(p).then((ok) => ok && onClose())}
      />
    </>
  );
}
