fn verification(client: Client, mut ssh: Command) {
    // ruleid: rust-tls-verification-disabled
    client.danger_accept_invalid_certs(true);
    // ruleid: rust-tls-verification-disabled
    client.danger_accept_invalid_hostnames(true);
    // ruleid: rust-tls-verification-disabled
    client.disable_verification(true);
    // ok: rust-tls-verification-disabled
    client.danger_accept_invalid_certs(false);

    // ruleid: rust-ssh-host-verification-disabled
    ssh.args(["-o", "StrictHostKeyChecking=no"]);
    // ruleid: rust-ssh-host-verification-disabled
    ssh.arg("-o").arg("StrictHostKeyChecking=off");
    // ok: rust-ssh-host-verification-disabled
    ssh.args(["-o", "StrictHostKeyChecking=yes"]);
}
