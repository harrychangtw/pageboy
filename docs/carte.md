# Moving over from Carte

Pageboy was called Carte until December 2026. It keeps its settings in `~/.pageboy`. While that folder does not exist and
`~/.carte` does, Pageboy uses `~/.carte` instead and says so when it starts; nothing in it is moved, copied or deleted. To
move over, copy your settings rather than starting from the example:

```sh
mkdir ~/.pageboy && cp ~/.carte/config.toml ~/.pageboy/config.toml
```

Your settings keep naming the key variables they named before, such as `CARTE_READER_KEY`, so pass those along in the
`claude mcp add` step of the [README's set-up](../README.md#set-up) until you rename them in the file. Load the
`extension` folder again as in the set-up, since the extension has a new name, and add the server again under its new
name. Tabs shared before were in a tab group called "Carte"; Pageboy makes its own group and leaves that one alone.
