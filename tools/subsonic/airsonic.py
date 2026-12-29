def start(server):
    # This image scans /music on first boot and creates the admin account.
    image = ("lscr.io/linuxserver/airsonic-advanced:11.1.4-ls201"
             "@sha256:05ab3464406da71d377a8aef10a509022becbde3f6da1efece5f73bcb8ba3fc4")
    return server.run(image, 4040), "admin", "admin"
