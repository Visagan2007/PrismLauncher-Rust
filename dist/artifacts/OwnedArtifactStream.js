import { pipeline } from "node:stream";
/** Keep the carrier and buffered output owned through production and retirement. */
export const ownArtifactStream = (source, output, { scope, streams, signal, cancellationFailure, label, }) => {
    output.on("error", () => undefined);
    streams.add(output);
    let producerComplete = false;
    const onAbort = () => {
        // Active I/O and validation own failure precedence; cancellation also
        // retires buffered output after production completes.
        if (!producerComplete || output.destroyed)
            return;
        output.destroy(cancellationFailure(signal?.reason));
    };
    const retired = new Promise((resolve) => {
        output.once("close", () => {
            streams.delete(output);
            signal?.removeEventListener("abort", onAbort);
            resolve();
        });
    });
    signal?.addEventListener("abort", onAbort, { once: true });
    if (signal?.aborted)
        onAbort();
    output.once("finish", () => {
        // A successful writable finish follows the transform's final validation.
        // Pipeline retirement may follow later while readable bytes remain buffered.
        producerComplete = true;
        if (signal?.aborted)
            onAbort();
    });
    void scope
        .run(async () => {
        await Promise.all([
            new Promise((resolve) => {
                pipeline(source, output, () => {
                    producerComplete = true;
                    if (signal?.aborted)
                        onAbort();
                    resolve();
                });
            }),
            retired,
        ]);
    })
        .catch((cause) => output.destroy(cause instanceof Error
        ? cause
        : new Error(`${label} stream ownership failed`, { cause })));
};
