package org.grinsight.fly;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.List;

/**
 * The copy the wallet renews by itself (ADR-080), on its way from the app's
 * private files into the folder the owner chose once. The wallet process has
 * sealed and checked the file; here only its framing is looked at. No Android
 * class is used, so that all of it runs in a test on a computer.
 */
final class CopyFolder {
    private CopyFolder() {}

    /** The private folder of the copies, inside the app's files. */
    static final String PRIVATE = "copies";
    static final String NAME = "GrinSight-copy-[0-9a-f]{8}\\.gst";
    private static final long MOST = (64L << 20) + 78;

    /** One folder of a document provider. An id names a document in it. */
    interface Place {
        /** Null: there is no document of this name. */
        String find(String name) throws IOException;
        String create(String name) throws IOException;
        InputStream read(String id) throws IOException;
        OutputStream write(String id) throws IOException;
        boolean renames(String id) throws IOException;
        /** The id after it, which may be another one. */
        String rename(String id, String name) throws IOException;
        void delete(String id) throws IOException;
    }

    /** What is remembered of one copy: the folder, how to call it, and the sums of what was written there. */
    static final class Note {
        final String tree;
        final String label;
        /** One sum, or two while the older document is being replaced by the newer. */
        final String sum;

        Note(String tree, String label, String sum) {
            this.tree = tree;
            this.label = label;
            this.sum = sum;
        }

        boolean wrote(String found) { return sum.contains(found); }

        static Path path(Path folder, String name) { return folder.resolve(name + ".tree"); }

        static Note read(Path folder, String name) {
            try {
                Path path = path(folder, name);
                if (Files.size(path) > 8192) return null;
                List<String> lines = Files.readAllLines(path, StandardCharsets.UTF_8);
                return lines.size() < 2 || lines.get(0).isEmpty() ? null
                        : new Note(lines.get(0), lines.get(1), lines.size() > 2 ? lines.get(2) : "");
            } catch (IOException | RuntimeException absent) {
                return null;
            }
        }

        void write(Path folder, String name) throws IOException {
            String clean = label.replaceAll("\\p{Cntrl}", " ");
            replace(path(folder, name), tree + "\n" + clean + "\n" + sum + "\n");
        }
    }

    /** The window reads it: {@code ok <milliseconds>}, {@code gone}, {@code foreign} or {@code failed}. */
    static void say(Path folder, String name, String word) {
        try {
            replace(folder.resolve(name + ".state"), word);
        } catch (IOException ignored) {
            // The window shows the state before it; the next round says it again.
        }
    }

    private static void replace(Path path, String text) throws IOException {
        Path next = path.resolveSibling(path.getFileName() + ".next");
        Files.write(next, text.getBytes(StandardCharsets.UTF_8));
        Files.move(next, path, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
    }

    /**
     * Put the private copy into the chosen folder. The document that is there
     * goes only after the new one beside it was read back whole, and only if
     * it is one this wallet wrote.
     */
    static String put(Path folder, String name, Place place, long now) {
        Note note = Note.read(folder, name);
        if (note == null || !name.matches(NAME)) return "gone";
        try {
            Path file = folder.resolve(name);
            if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)) return "failed";
            String sum = sum(Files.newInputStream(file), true);
            String part = name + ".part";
            String there = place.find(name);
            String beside = place.find(part);
            if (there == null && beside != null && note.wrote(sum(place.read(beside), false)) && place.renames(beside)) {
                // cut between the two last steps: what stands beside is whole
                there = place.rename(beside, name);
                beside = null;
            }
            if (beside != null) place.delete(beside);
            String old = there == null ? null : sum(place.read(there), false);
            if (sum.equals(old)) {
                if (!sum.equals(note.sum)) new Note(note.tree, note.label, sum).write(folder, name);
                return "ok " + now;
            }
            // an empty one is ours too: a provider that cannot rename was cut there
            if (old != null && !note.wrote(old) && !old.equals(EMPTY)) return "foreign";
            String made = place.create(part);
            if (made == null) return "failed";
            if (!place.renames(made)) {
                place.delete(made);
                made = there == null ? place.create(name) : there;
                if (made == null || !copied(file, place, made, sum)) return "failed";
            } else {
                if (!copied(file, place, made, sum)) {
                    place.delete(made);
                    return "failed";
                }
                // both are known as ours from here on, whichever step comes last
                new Note(note.tree, note.label, old == null ? sum : sum + " " + old).write(folder, name);
                if (there != null) place.delete(there);
                if (place.rename(made, name) == null) return "failed";
            }
            new Note(note.tree, note.label, sum).write(folder, name);
            return "ok " + now;
        } catch (SecurityException refused) {
            return "gone";
        } catch (IOException | RuntimeException unavailable) {
            return "failed";
        }
    }

    private static boolean copied(Path file, Place place, String id, String sum) throws IOException {
        try (InputStream from = Files.newInputStream(file, LinkOption.NOFOLLOW_LINKS); OutputStream to = place.write(id)) {
            if (to == null) return false;
            byte[] block = new byte[64 * 1024];
            for (int n; (n = from.read(block)) > 0; ) to.write(block, 0, n);
        }
        return sum.equals(sum(place.read(id), true));
    }

    private static final String EMPTY = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /** {@code framed}: a file of the wallet begins as one; anything else is not carried out. */
    private static String sum(InputStream source, boolean framed) throws IOException {
        try (InputStream in = source) {
            if (in == null) throw new IOException("no stream");
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] mark = "GrinSight-Move-1\2".getBytes(StandardCharsets.US_ASCII);
            byte[] block = new byte[64 * 1024];
            long size = 0;
            for (int n; (n = in.read(block)) > 0; size += n) {
                for (int i = 0; framed && i < n && size + i < mark.length; i++) {
                    if (block[i] != mark[(int) size + i]) throw new IOException("not a copy");
                }
                if (size + n > MOST) throw new IOException("too large");
                digest.update(block, 0, n);
            }
            if (framed && size <= 78) throw new IOException("not a copy");
            StringBuilder hex = new StringBuilder(64);
            for (byte b : digest.digest()) hex.append(String.format("%02x", b));
            return hex.toString();
        } catch (NoSuchAlgorithmException impossible) {
            throw new IOException(impossible);
        }
    }
}
