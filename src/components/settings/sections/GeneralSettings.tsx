import { Switch } from "@/components/ui/switch";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { SettingsSectionProps } from "../types";
import { SettingsGroup, SettingsRow } from "../ui";
import { toast } from "sonner";
import { COMMANDS, UI } from "@/lib/constants.generated";
import { AppearancePicker } from "../AppearancePicker";
import { useBarAppearance } from "../useBarAppearance";
import { UpdatesGroup } from "../UpdatesGroup";
import { NotificationsGroup } from "../NotificationsGroup";
import { CursorColorPicker } from "../CursorColorPicker";

export default function GeneralSettings(_props: SettingsSectionProps) {
  const [autoLaunchEnabled, setAutoLaunchEnabled] = useState(false);
  const [autoLaunchLoading, setAutoLaunchLoading] = useState(false);
  const {
    value: barAppearance,
    saving: barAppearanceLoading,
    change: handleBarAppearanceChange,
  } = useBarAppearance();
  const [followCursorDisplay, setFollowCursorDisplay] = useState(true);
  const [followCursorLoading, setFollowCursorLoading] = useState(false);
  const [cursorColor, setCursorColor] = useState<string>(UI.AGENT_CURSOR_COLORS_DEFAULT);
  const [cursorColorSaving, setCursorColorSaving] = useState(false);
  const [launchGreeting, setLaunchGreeting] = useState(true);
  const [launchGreetingSaving, setLaunchGreetingSaving] = useState(false);
  const [firstRunIntro, setFirstRunIntro] = useState(true);
  const [quietAtLogin, setQuietAtLogin] = useState(true);
  const [noVoiceNotice, setNoVoiceNotice] = useState(true);
  const [cues, setCues] = useState({ listening: true, got_it: true, failed: true });

  // Load auto-launch status on component mount
  useEffect(() => {
    const loadInitialData = async () => {
      try {
        // Load auto-launch status
        const enabled = await invoke<boolean>(COMMANDS.AUTOSTART_IS_AUTOSTART_ENABLED);
        setAutoLaunchEnabled(enabled);

        // Load "follow cursor across displays"
        const barSettings = await invoke<{
          follow_cursor_display?: boolean;
          agent_cursor_color?: string;
        }>(COMMANDS.SETTINGS_GET_FLOATING_BAR_SETTINGS);
        if (typeof barSettings?.follow_cursor_display === "boolean") {
          setFollowCursorDisplay(barSettings.follow_cursor_display);
        }
        if (typeof barSettings?.agent_cursor_color === "string") {
          setCursorColor(barSettings.agent_cursor_color);
        }
        // Its own try, so a failure reading audio settings cannot reach the
        // catch below and switch "Open at login" off on a person who has it on.
        // Unreadable leaves the greeting on, the answer the backend also gives.
        try {
          const audio = await invoke<{
            launch_greeting?: boolean;
            first_run_intro?: boolean;
            quiet_at_login?: boolean;
            no_voice_notice?: boolean;
            listening_cue?: boolean;
            got_it_cue?: boolean;
            failed_cue?: boolean;
          }>(
            COMMANDS.SETTINGS_GET_AUDIO_SETTINGS,
          );
          if (typeof audio?.launch_greeting === "boolean") {
            setLaunchGreeting(audio.launch_greeting);
          }
          if (typeof audio?.first_run_intro === "boolean") {
            setFirstRunIntro(audio.first_run_intro);
          }
          if (typeof audio?.quiet_at_login === "boolean") {
            setQuietAtLogin(audio.quiet_at_login);
          }
          if (typeof audio?.no_voice_notice === "boolean") {
            setNoVoiceNotice(audio.no_voice_notice);
          }
          setCues((current) => ({
            listening: audio?.listening_cue ?? current.listening,
            got_it: audio?.got_it_cue ?? current.got_it,
            failed: audio?.failed_cue ?? current.failed,
          }));
        } catch (greetingError) {
          console.error("Failed to load the launch greeting setting:", greetingError);
        }
      } catch (error) {
        console.error("Failed to load initial data:", error);
        // Default to false if unable to determine status
        setAutoLaunchEnabled(false);
      }
    };

    loadInitialData();
  }, []);

  const handleAutoLaunchChange = async (enabled: boolean) => {
    if (autoLaunchLoading) return;

    setAutoLaunchLoading(true);

    try {
      if (enabled) {
        await invoke<boolean>(COMMANDS.AUTOSTART_ENABLE_AUTOSTART);
        setAutoLaunchEnabled(true);
        console.log("Auto-launch enabled - Juno will start when you log in");
      } else {
        await invoke<boolean>(COMMANDS.AUTOSTART_DISABLE_AUTOSTART);
        setAutoLaunchEnabled(false);
        console.log("Auto-launch disabled");
      }
    } catch (error) {
      console.error("Failed to update auto-launch setting:", error);
      // Revert the state if the operation failed
      const currentStatus = await invoke<boolean>(COMMANDS.AUTOSTART_IS_AUTOSTART_ENABLED).catch(
        () => false
      );
      setAutoLaunchEnabled(currentStatus);
    } finally {
      setAutoLaunchLoading(false);
    }
  };

  const handleFollowCursorChange = async (enabled: boolean) => {
    if (followCursorLoading) return;
    setFollowCursorLoading(true);
    try {
      // Read-modify-write: this command takes the whole settings object.
      const current = await invoke<Record<string, unknown>>(
        COMMANDS.SETTINGS_GET_FLOATING_BAR_SETTINGS,
      );
      await invoke(COMMANDS.SETTINGS_SET_FLOATING_BAR_SETTINGS, {
        settings: { ...current, follow_cursor_display: enabled },
      });
      setFollowCursorDisplay(enabled);
    } catch (error) {
      console.error("Failed to update follow-cursor setting:", error);
      toast.error("Failed to update setting", {
        description: error as string,
      });
    } finally {
      setFollowCursorLoading(false);
    }
  };

  const handleCursorColorChange = async (id: string) => {
    if (cursorColorSaving || id === cursorColor) return;
    const previous = cursorColor;
    // Show the choice at once; put it back only if saving fails.
    setCursorColor(id);
    setCursorColorSaving(true);
    try {
      // Read-modify-write: this command takes the whole settings object.
      const current = await invoke<Record<string, unknown>>(
        COMMANDS.SETTINGS_GET_FLOATING_BAR_SETTINGS,
      );
      await invoke(COMMANDS.SETTINGS_SET_FLOATING_BAR_SETTINGS, {
        settings: { ...current, agent_cursor_color: id },
      });
    } catch (error) {
      console.error("Failed to update cursor color:", error);
      setCursorColor(previous);
      toast.error("Failed to update setting", {
        description: error as string,
      });
    } finally {
      setCursorColorSaving(false);
    }
  };

  const saveSpeechSwitch = async (
    command: string,
    enabled: boolean,
    previous: boolean,
    set: (value: boolean) => void,
  ) => {
    set(enabled);
    try {
      await invoke(command, { enabled });
    } catch (error) {
      console.error("Failed to update setting:", error);
      set(previous);
      toast.error("Failed to update setting", {
        description: error as string,
      });
    }
  };

  const handleLaunchGreetingChange = async (enabled: boolean) => {
    if (launchGreetingSaving) return;
    const previous = launchGreeting;
    setLaunchGreeting(enabled);
    setLaunchGreetingSaving(true);
    try {
      await invoke(COMMANDS.GREETING_SET_LAUNCH_GREETING, { enabled });
    } catch (error) {
      console.error("Failed to update launch greeting:", error);
      setLaunchGreeting(previous);
      toast.error("Failed to update setting", {
        description: error as string,
      });
    } finally {
      setLaunchGreetingSaving(false);
    }
  };

  return (
    <div className="space-y-6">
      <SettingsGroup
        title="Appearance"
        footer="Every look covers the same moments: resting, listening, dictating, done."
      >
        <SettingsRow
          id="bar-appearance"
          below={
            <AppearancePicker
              value={barAppearance}
              onChange={handleBarAppearanceChange}
              disabled={barAppearanceLoading}
            />
          }
        />
        <SettingsRow
          htmlFor="follow-cursor-display"
          label="Follow me across displays"
          description="The bar moves to whichever display your cursor is on."
        >
          <Switch
            id="follow-cursor-display"
            checked={followCursorDisplay}
            onCheckedChange={handleFollowCursorChange}
            disabled={followCursorLoading}
          />
        </SettingsRow>
        <SettingsRow
          id="cursor-color"
          label={<span id="cursor-color-label">Cursor color</span>}
          description="The glow that shows where Juno is working on your screen."
        >
          <CursorColorPicker
            value={cursorColor}
            onChange={handleCursorColorChange}
            disabled={cursorColorSaving}
            labelledBy="cursor-color-label"
          />
        </SettingsRow>
      </SettingsGroup>

      <SettingsGroup title="Startup">
        <SettingsRow
          htmlFor="auto-launch"
          label="Open at login"
          description="Juno is in the menu bar as soon as you log in."
        >
          <Switch
            id="auto-launch"
            checked={autoLaunchEnabled}
            onCheckedChange={handleAutoLaunchChange}
            disabled={autoLaunchLoading}
          />
        </SettingsRow>
        <SettingsRow
          htmlFor="launch-greeting"
          label="Say hello at launch"
          description="Juno says a quick hello each time she starts."
        >
          <Switch
            id="launch-greeting"
            checked={launchGreeting}
            onCheckedChange={handleLaunchGreetingChange}
            disabled={launchGreetingSaving}
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="first-run-intro"
          label="Introduce Juno after setup"
          description="Juno says who she is once, when setup finishes."
        >
          <Switch
            id="first-run-intro"
            checked={firstRunIntro}
            onCheckedChange={(on) =>
              saveSpeechSwitch(COMMANDS.GREETING_SET_FIRST_RUN_INTRO, on, firstRunIntro, setFirstRunIntro)
            }
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="quiet-at-login"
          label="Stay quiet at login"
          description="No spoken hello when Juno opens right after your Mac starts."
        >
          <Switch
            id="quiet-at-login"
            checked={quietAtLogin}
            onCheckedChange={(on) =>
              saveSpeechSwitch(COMMANDS.GREETING_SET_QUIET_AT_LOGIN, on, quietAtLogin, setQuietAtLogin)
            }
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="no-voice-notice"
          label="Tell me when Juno has no voice"
          description="A notification, once per run, when no voice is allowed to speak."
        >
          <Switch
            id="no-voice-notice"
            checked={noVoiceNotice}
            onCheckedChange={(on) =>
              saveSpeechSwitch(COMMANDS.GREETING_SET_NO_VOICE_NOTICE, on, noVoiceNotice, setNoVoiceNotice)
            }
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="listening-cue"
          label="Listening sound"
          description="Plays the short sound when Juno starts listening. Play sounds turns all of them off."
        >
          <Switch
            id="listening-cue"
            checked={cues.listening}
            onCheckedChange={(on) => {
              const previous = cues.listening;
              setCues((c) => ({ ...c, listening: on }));
              invoke(COMMANDS.SOUND_SET_CUE_ENABLED, { cue: "listening", enabled: on }).catch((error) => {
                console.error("Failed to update setting:", error);
                setCues((c) => ({ ...c, listening: previous }));
                toast.error("Failed to update setting", { description: String(error) });
              });
            }}
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="got-it-cue"
          label="Got-it sound"
          description="Plays the falling sound when you let go and she is working. Play sounds turns all of them off."
        >
          <Switch
            id="got-it-cue"
            checked={cues.got_it}
            onCheckedChange={(on) => {
              const previous = cues.got_it;
              setCues((c) => ({ ...c, got_it: on }));
              invoke(COMMANDS.SOUND_SET_CUE_ENABLED, { cue: "got_it", enabled: on }).catch((error) => {
                console.error("Failed to update setting:", error);
                setCues((c) => ({ ...c, got_it: previous }));
                toast.error("Failed to update setting", { description: String(error) });
              });
            }}
          />
        </SettingsRow>
        <SettingsRow
          advanced
          htmlFor="failed-cue"
          label="Failed sound"
          description="Plays the sound when something you asked for did not happen. Play sounds turns all of them off."
        >
          <Switch
            id="failed-cue"
            checked={cues.failed}
            onCheckedChange={(on) => {
              const previous = cues.failed;
              setCues((c) => ({ ...c, failed: on }));
              invoke(COMMANDS.SOUND_SET_CUE_ENABLED, { cue: "failed", enabled: on }).catch((error) => {
                console.error("Failed to update setting:", error);
                setCues((c) => ({ ...c, failed: previous }));
                toast.error("Failed to update setting", { description: String(error) });
              });
            }}
          />
        </SettingsRow>
      </SettingsGroup>

      <NotificationsGroup />

      <UpdatesGroup />

    </div>
  );
}
