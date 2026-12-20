import { open } from "@tauri-apps/plugin-dialog";

export async function chooseLibraryFolder(): Promise<string | null> {
  const selection = await open({ directory: true, multiple: false, title: "Choose a folder of photos and videos" });
  return typeof selection === "string" ? selection : null;
}
