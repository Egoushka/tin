package io.github.egoushka.tin;

interface ITinService {
    // Shizuku calls this transaction code when it unbinds or replaces the service.
    void destroy() = 16777114;

    // One line: whether the tin and agent children are alive and how many times each has been started.
    String status() = 1;

    // The app's ISpeech binder; @tin-speech forwards to it. The app calls this again after every restart.
    void setSpeech(IBinder speech) = 2;

    // Stop the device agent's active control leases locally.
    void stopControl() = 3;

    // One JSON line to the shared @tin-presence state host (poll state, send an owner event).
    String presenceRequest(String line) = 4;
}
