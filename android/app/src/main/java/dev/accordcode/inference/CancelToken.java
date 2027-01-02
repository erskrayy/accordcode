package dev.accordcode.inference;

public final class CancelToken {
    private boolean cancelled;
    private Runnable hook;

    public void cancel() {
        Runnable h;
        synchronized (this) { cancelled = true; h = hook; }
        if (h != null) h.run();
    }
    public synchronized boolean isCancelled() { return cancelled; }
    public void check() {
        if (isCancelled()) throw new InferenceException(InferenceException.Kind.CANCELLED);
    }
    /** One listener at a time; runs at once if already cancelled. Brokers may use it while executing. */
    public void onCancel(Runnable r) {
        boolean now;
        synchronized (this) { hook = r; now = cancelled; }
        if (now && r != null) r.run();
    }
}
