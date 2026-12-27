// File references in a reply (sessions/links.ts) as links into the Files panel. One is a button
// once Imperium Core has placed it in the session's folders; one it refuses is text with the reason
// in a tooltip; one that names no file is plain text. The Markdown around them is the shared
// component's: only its text, inline code and links are drawn here.

import { Children, createContext, createElement, isValidElement, useContext, useEffect, useState, useSyncExternalStore, type HTMLAttributes, type ReactNode } from "react";
import { Markdown, type MarkdownComponents } from "@imperium/ui";

import { Tooltip } from "../components/Tooltip.tsx";
import { openAt } from "../files/openAt.ts";
import { hrefTarget, linkPieces, linkResolver, onLinkResolver, parseReference, type FileReference, type FileVerdict } from "../sessions/links.ts";

/** Where `path` lies in the open session; null until the answer is there. */
function useVerdict(path: string): FileVerdict | null {
  const resolver = useSyncExternalStore(onLinkResolver, linkResolver, linkResolver);
  const [held, setHeld] = useState<{ resolver: typeof resolver; path: string; verdict: FileVerdict } | null>(null);
  useEffect(() => {
    if (!resolver) return;
    let live = true;
    void resolver.resolve(path).then((verdict) => live && setHeld({ resolver, path, verdict }));
    return () => {
      live = false;
    };
  }, [resolver, path]);
  return held && held.resolver === resolver && held.path === path ? held.verdict : null;
}

function Refused({ reason, children }: { reason: string; children: ReactNode }) {
  return (
    <Tooltip text={`This link does not open: ${reason}`}>
      <span className="md-link-blocked" tabIndex={0}>
        {children}
      </span>
    </Tooltip>
  );
}

/** One reference. `explicit`: the reply made it a link, so a file that is not there is said too, not left as text. */
function FileLink({ reference, explicit = false, children }: { reference: FileReference; explicit?: boolean; children: ReactNode }) {
  const verdict = useVerdict(reference.path);
  if (verdict?.kind === "file") {
    return (
      <button type="button" className="file-link" onClick={() => openAt(verdict.root, verdict.path, reference.line, reference.column)}>
        {children}
      </button>
    );
  }
  if (verdict?.kind === "refused" || (explicit && verdict?.kind === "missing")) return <Refused reason={verdict.reason}>{children}</Refused>;
  return <>{children}</>;
}

/** True inside a code block or a link, where text is not searched for references. */
const Verbatim = createContext(false);

/** What the Markdown component hands an element: its attributes, and the syntax node it came from. */
type Drawn = HTMLAttributes<HTMLElement> & { node?: unknown };

/** `children` with the references in their text as links; elements among them draw themselves. */
function Linked({ children }: { children?: ReactNode }) {
  if (useContext(Verbatim)) return <>{children}</>;
  return (
    <>
      {Children.map(children, (child) =>
        typeof child === "string"
          ? linkPieces(child).map((piece, index) =>
              typeof piece === "string" ? (
                piece
              ) : (
                <FileLink key={index} reference={piece.reference}>
                  {piece.text}
                </FileLink>
              ),
            )
          : child,
      )}
    </>
  );
}

const textOf = (node: ReactNode): string =>
  Children.toArray(node)
    .map((child) => (typeof child === "string" ? child : isValidElement<{ children?: ReactNode }>(child) ? textOf(child.props.children) : ""))
    .join("");

/** The elements whose own text is searched. */
const TEXT_TAGS = ["p", "li", "td", "th", "strong", "em", "del", "h1", "h2", "h3", "h4", "h5", "h6"] as const;

const textTag = (tag: (typeof TEXT_TAGS)[number]) =>
  function TextTag({ node: _node, children, ...rest }: Drawn) {
    return createElement(tag, rest, <Linked>{children}</Linked>);
  };

function InlineCode({ node: _node, children, ...rest }: Drawn) {
  const verbatim = useContext(Verbatim);
  const reference = verbatim ? null : parseReference(textOf(children).trim());
  const code = <code {...rest}>{children}</code>;
  return reference ? <FileLink reference={reference}>{code}</FileLink> : code;
}

function Block({ node: _node, children, ...rest }: Drawn) {
  return (
    <Verbatim value={true}>
      <pre {...rest}>{children}</pre>
    </Verbatim>
  );
}

function Anchor({ node: _node, children, href = "", ...rest }: Drawn & { href?: string }) {
  const target = hrefTarget(href, textOf(children));
  const inner = <Verbatim value={true}>{children}</Verbatim>;
  if (target.kind === "none") return <Refused reason="it has no address Imperium can follow">{inner}</Refused>;
  if (target.kind === "file") {
    return (
      <FileLink reference={target.reference} explicit>
        {inner}
      </FileLink>
    );
  }
  return (
    <a {...rest} href={href}>
      {inner}
    </a>
  );
}

const COMPONENTS = {
  ...Object.fromEntries(TEXT_TAGS.map((tag) => [tag, textTag(tag)])),
  code: InlineCode,
  pre: Block,
  a: Anchor,
} as MarkdownComponents;

/** A reply's Markdown, with the files it names as links. */
export function TranscriptMarkdown({ children }: { children: string }) {
  return <Markdown components={COMPONENTS}>{children}</Markdown>;
}
