"""Setup's one download: the pinned Kokoro weights and English voices, into `$IMPERIUM_MEDIA_MODELS`.

Run only by the daemon's setup, after the user consented. No token is sent.
"""

from huggingface_hub import snapshot_download

from imperium_media.pipelines.kokoro import FILES, REPO, REVISION, models_dir


def main() -> None:
    snapshot_download(
        REPO,
        revision=REVISION,
        local_dir=models_dir(),
        allow_patterns=list(FILES),
        token=False,
    )


if __name__ == "__main__":
    main()
