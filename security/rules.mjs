import { exec as launch, execFile, execSync, spawn } from "node:child_process";

export function checks(program, args, ca) {
    // ruleid: javascript-child-process-shell
    launch(program);
    // ruleid: javascript-child-process-shell
    execSync(program);
    // ruleid: javascript-child-process-shell
    spawn(program, args, { shell: true, stdio: "pipe" });
    // ok: javascript-child-process-shell
    execFile(program, args);

    // ruleid: javascript-tls-verification-disabled
    process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
    // ruleid: javascript-tls-verification-disabled
    const insecure = { ca, rejectUnauthorized: false };
    // ok: javascript-tls-verification-disabled
    const secure = { ca, rejectUnauthorized: true };

    return [insecure, secure];
}
