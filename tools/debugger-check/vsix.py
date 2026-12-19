"""Packs a VS Code extension directory as a VSIX: for the checks (`vscode.py`) and for the personal
install (`install.py`). Standard library only."""
import json
import os
import zipfile


def vsix(directory, destination):
    """Packs the extension in `directory` as a VSIX that VS Code installs like any other."""
    with open(os.path.join(directory, "package.json"), encoding="utf-8") as file:
        manifest = json.load(file)
    identity = '<Identity Language="en-US" Id="%s" Version="%s" Publisher="%s"/>' % (
        manifest["name"], manifest["version"], manifest["publisher"])
    with zipfile.ZipFile(destination, "w") as archive:
        archive.writestr("[Content_Types].xml", '<?xml version="1.0" encoding="utf-8"?><Types xmlns='
                         '"http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension=".json" '
                         'ContentType="application/json"/><Default Extension=".js" ContentType="application/javascript"/>'
                         '<Default Extension=".md" ContentType="text/markdown"/><Default Extension=".vsixmanifest" '
                         'ContentType="text/xml"/></Types>')
        archive.writestr("extension.vsixmanifest", '<?xml version="1.0" encoding="utf-8"?><PackageManifest Version="2.0.0" '
                         'xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011"><Metadata>%s<DisplayName>%s'
                         '</DisplayName><Description>%s</Description><Properties><Property Id="Microsoft.VisualStudio.Code.'
                         'Engine" Value="%s"/></Properties></Metadata><Installation><InstallationTarget Id="Microsoft.'
                         'VisualStudio.Code"/></Installation><Dependencies/><Assets><Asset Type="Microsoft.VisualStudio.'
                         'Code.Manifest" Path="extension/package.json" Addressable="true"/></Assets></PackageManifest>'
                         % (identity, manifest["displayName"], manifest["description"], manifest["engines"]["vscode"]))
        for root, folders, files in os.walk(directory):
            folders[:] = [name for name in folders if name not in ("test", "test-support", "node_modules")]
            for name in files:
                path = os.path.join(root, name)
                archive.write(path, "extension/" + os.path.relpath(path, directory).replace(os.sep, "/"))
