def start(server):
    # Connectical's Supysonic 0.7.9 image creates admin on first boot and defaults to FastCGI.
    image = ("registry.gitlab.com/connectical/container/supysonic"
             "@sha256:6341a570cd5501c04d4dc8f2f22979240f873bf2215b898fb28f62960ffef3c8")
    setup = """supysonic-cli folder add Music /music
supysonic-cli folder scan --foreground
exec flask --app 'supysonic.web:create_application()' run -h 0.0.0.0"""
    return server.run(image, 5000, command=("sh", "-ec", setup)), "admin", "admin"
