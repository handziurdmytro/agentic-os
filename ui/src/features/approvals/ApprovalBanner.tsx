import type { PendingApproval } from "../../api/types";
import styles from "./ApprovalBanner.module.scss";

interface ApprovalBannerProps {
  approvals: PendingApproval[];
  busyCallId: string | null;
  onDecide: (approval: PendingApproval, approved: boolean) => void;
}

export function ApprovalBanner({ approvals, busyCallId, onDecide }: ApprovalBannerProps) {
  if (approvals.length === 0) {
    return null;
  }

  return (
    <section className={styles.stack} aria-label="Pending approvals">
      {approvals.map((item) => {
        const busy = busyCallId === item.call_id;
        return (
          <div key={item.call_id} className={styles.card}>
            <div className={styles.info}>
              <div className={styles.title}>
                Approval required: {item.tool} ({item.risk})
              </div>
              <div className={styles.reason}>{item.reason}</div>
              <pre className={styles.payload}>{JSON.stringify(item.input, null, 2)}</pre>
            </div>
            <div className={styles.actions}>
              <button
                type="button"
                className={styles.allow}
                disabled={busy}
                onClick={() => onDecide(item, true)}
              >
                Allow
              </button>
              <button
                type="button"
                className={styles.deny}
                disabled={busy}
                onClick={() => onDecide(item, false)}
              >
                Deny
              </button>
            </div>
          </div>
        );
      })}
    </section>
  );
}
